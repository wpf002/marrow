//! Judges a boot that must end in one particular fatal fault.

use std::ops::Range;

use abi::layout::{IMAGE_END, IMAGE_START};
use bootinfo::layout::PAGE_SIZE;

use crate::evidence::Evidence;
use crate::serial;

pub const PANIC_PREFIX: &str = "[panic] ";
pub const LAST_LINE: &str = "[panic] halted";
/// Ends the report of a fault that struck while another one was being reported.
pub const NESTED_LAST_LINE: &str = "[panic] halted while reporting";
pub const TEST_PASSED_PREFIX: &str = "[info] test passed";
const KERNEL_START_PREFIX: &str = "[info] MarrowOS ";
const TARGET_PREFIX: &str = "[test] ";
const TARGET_SEPARATOR: &str = ": target ";

/// The lines that follow the description of an exception.
const REGISTER_LINES: [&[&str]; 6] = [
    &["cr2", "cr3", "rip"],
    &["rsp", "rflags", "cs", "ss"],
    &["rax", "rbx", "rcx", "rdx"],
    &["rsi", "rdi", "rbp", "r8"],
    &["r9", "r10", "r11", "r12"],
    &["r13", "r14", "r15"],
];

pub enum ExpectedFault {
    Exception {
        /// Everything before the registers, without the `[panic] ` prefix.
        description: &'static [&'static str],
        target: Option<Target>,
    },
    /// An exception that strikes before the report of an earlier fault has any output. It is
    /// reported on serial only.
    ExceptionWhileReporting { description: &'static [&'static str], target: Target },
    /// An exception that stops the kernel while a user program runs.
    ExceptionInProgram {
        description: &'static [&'static str],
        /// What the program keeps in that register.
        r15: u64,
    },
    /// A Rust panic with this message.
    Panic { message: &'static str },
}

/// The address that the test announces before it causes the fault.
pub struct Target {
    pub range: Range<u64>,
    pub hit: Hit,
}

/// How the reported registers relate to the target.
pub enum Hit {
    /// `cr2` is the target.
    Exact,
    /// `cr2` lies in the page that starts at the target.
    SamePage,
    /// `cr2` and `rip` are the target.
    Execute,
}

/// Passes only if the expected fault is the first failure of the only boot, its report is complete
/// and the last thing on serial, and the screen shows it as well if it should.
pub fn check(expected: &ExpectedFault, evidence: &Evidence) -> Result<(), String> {
    let lines = &evidence.serial;
    let count = |prefix: &str| lines.iter().filter(|line| line.starts_with(prefix)).count();
    if count(TEST_PASSED_PREFIX) > 0 {
        return Err("the test passed instead of faulting".to_owned());
    }
    let starts = count(KERNEL_START_PREFIX);
    if starts != 1 {
        return Err(format!("the kernel started {starts} times"));
    }
    let first = serial::first_failure_index(lines).ok_or("no fault was reported")?;
    let (before, report) = lines.split_at(first);
    let report: Vec<&str> =
        report.iter().map(String::as_str).filter(|line| !line.is_empty()).collect();

    match expected {
        ExpectedFault::Exception { description, target } => {
            let registers = parse_exception(&report, description, LAST_LINE)?;
            if let Some(target) = target {
                check_target(target, announced_target(before)?, &registers)?;
            }
        }
        ExpectedFault::ExceptionWhileReporting { description, target } => {
            let registers = parse_exception(&report, description, NESTED_LAST_LINE)?;
            return check_target(target, announced_target(before)?, &registers);
        }
        ExpectedFault::ExceptionInProgram { description, r15 } => {
            check_program(&parse_exception(&report, description, LAST_LINE)?, *r15)?;
        }
        ExpectedFault::Panic { message } => check_panic(&report, message)?,
    }
    check_screen(&evidence.screen, &report[..report.len() - 1])
}

/// Matches the report line by line and returns the registers.
fn parse_exception<'a>(
    report: &[&'a str],
    description: &[&str],
    last_line: &str,
) -> Result<Vec<(&'a str, u64)>, String> {
    let mut lines = report.iter();
    for expected in description {
        expect_line(lines.next(), &format!("{PANIC_PREFIX}{expected}"))?;
    }
    let mut registers = Vec::new();
    for names in REGISTER_LINES {
        let line = lines.next().ok_or("the report ends before the last register")?;
        let values = parse_registers(line, names)
            .ok_or_else(|| format!("{line:?} does not list the registers {names:?}"))?;
        registers.extend(values);
    }
    expect_end(lines, last_line)?;
    Ok(registers)
}

fn check_panic(report: &[&str], message: &str) -> Result<(), String> {
    let (first, rest) = report.split_first().ok_or("no fault was reported")?;
    let location = first
        .strip_prefix(PANIC_PREFIX)
        .and_then(|line| line.strip_suffix(message))
        .and_then(|line| line.strip_suffix(": "));
    if !location.is_some_and(is_source_location) {
        return Err(format!("the guest reported {first:?}, not a panic with {message:?}"));
    }
    expect_end(rest.iter(), LAST_LINE)
}

/// Accepts `file:line:column`.
fn is_source_location(text: &str) -> bool {
    let mut parts = text.rsplitn(3, ':');
    let is_number = |part: Option<&str>| part.is_some_and(|part| part.parse::<u32>().is_ok());
    is_number(parts.next())
        && is_number(parts.next())
        && parts.next().is_some_and(|file| file.ends_with(".rs"))
}

fn expect_end<'a>(
    mut rest: impl Iterator<Item = &'a &'a str>,
    last_line: &str,
) -> Result<(), String> {
    expect_line(rest.next(), last_line)?;
    match rest.next() {
        Some(line) => Err(format!("{line:?} follows the end of the report")),
        None => Ok(()),
    }
}

fn expect_line(actual: Option<&&str>, expected: &str) -> Result<(), String> {
    match actual {
        Some(line) if *line == expected => Ok(()),
        Some(line) => Err(format!("the guest reported {line:?}, not {expected:?}")),
        None => Err(format!("the report ends before {expected:?}")),
    }
}

/// Parses `[panic] name value name value ...` with exactly these names.
fn parse_registers<'a>(line: &'a str, names: &[&str]) -> Option<Vec<(&'a str, u64)>> {
    let mut words = line.strip_prefix(PANIC_PREFIX)?.split(' ');
    let registers = names
        .iter()
        .map(|&expected| {
            let name = words.next().filter(|&name| name == expected)?;
            Some((name, parse_address(words.next()?)?))
        })
        .collect::<Option<Vec<_>>>()?;
    words.next().is_none().then_some(registers)
}

/// Accepts exactly the form that the kernel prints: `0x` and 16 digits.
fn parse_address(text: &str) -> Option<u64> {
    const DIGITS: usize = 16;
    let digits = text.strip_prefix("0x").filter(|digits| digits.len() == DIGITS)?;
    u64::from_str_radix(digits, 16).ok()
}

fn announced_target(before: &[String]) -> Result<u64, String> {
    let mut announcements = before.iter().filter(|line| line.starts_with(TARGET_PREFIX));
    let (Some(line), None) = (announcements.next(), announcements.next()) else {
        return Err("the test did not announce exactly one target".to_owned());
    };
    line.split_once(TARGET_SEPARATOR)
        .and_then(|(_, address)| parse_address(address))
        .ok_or_else(|| format!("{line:?} has no target address"))
}

fn register(registers: &[(&str, u64)], name: &str) -> Result<u64, String> {
    let found = registers.iter().find(|(candidate, _)| *candidate == name);
    found.map(|&(_, value)| value).ok_or_else(|| format!("the report has no {name}"))
}

/// The registers must be those of the program, not of the kernel code that reports them.
fn check_program(registers: &[(&str, u64)], expected_r15: u64) -> Result<(), String> {
    const RING_3: u64 = 3;
    let [rip, cs, r15] = ["rip", "cs", "r15"].map(|name| register(registers, name));
    let (rip, cs, r15) = (rip?, cs?, r15?);
    if (IMAGE_START..IMAGE_END).contains(&rip) && cs & RING_3 == RING_3 && r15 == expected_r15 {
        Ok(())
    } else {
        Err(format!("rip {rip:#x}, cs {cs:#x} and r15 {r15:#x} aren't those of the program"))
    }
}

fn check_target(target: &Target, address: u64, registers: &[(&str, u64)]) -> Result<(), String> {
    if !target.range.contains(&address) {
        let Range { start, end } = target.range;
        return Err(format!("the target {address:#x} is not in {start:#x}..{end:#x}"));
    }
    let (cr2, rip) = (register(registers, "cr2")?, register(registers, "rip")?);
    let cr2_matches = match target.hit {
        Hit::Exact | Hit::Execute => cr2 == address,
        Hit::SamePage => cr2.checked_sub(address).is_some_and(|offset| offset < PAGE_SIZE),
    };
    if !cr2_matches {
        return Err(format!("cr2 is {cr2:#x}, but the target is {address:#x}"));
    }
    if matches!(target.hit, Hit::Execute) && rip != address {
        return Err(format!("rip is {rip:#x}, but the target is {address:#x}"));
    }
    Ok(())
}

fn check_screen(screen: &[String], report: &[&str]) -> Result<(), String> {
    if screen.windows(report.len()).any(|rows| rows == report) {
        Ok(())
    } else {
        Err("the screen does not show the whole report".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: u64 = 0xffff_d000_0000_0000;
    const RANGE: Range<u64> = TARGET..TARGET + 0x10_0000;
    const DESCRIPTION: &[&str] =
        &["exception 14 (page fault), error code 0x2", "page fault: write to an unmapped page"];

    /// Positions in `passing_serial`.
    const REPORT_START: usize = 3;
    const CR2_LINE: usize = 5;

    fn expected(hit: Hit) -> ExpectedFault {
        let target = Some(Target { range: RANGE, hit });
        ExpectedFault::Exception { description: DESCRIPTION, target }
    }

    fn cr2_line(cr2: u64, rip: u64) -> String {
        format!("[panic] cr2 {cr2:#018x} cr3 {:#018x} rip {rip:#018x}", 0x1000)
    }

    fn passing_serial() -> Vec<String> {
        let mut lines = vec![
            "[loader] start".to_owned(),
            "[info] MarrowOS 0.1.0".to_owned(),
            format!("[test] stack-overflow: target {TARGET:#018x}"),
        ];
        lines.extend(DESCRIPTION.iter().map(|line| format!("[panic] {line}")));
        lines.push(cr2_line(TARGET, TARGET));
        for names in &REGISTER_LINES[1..] {
            let values: Vec<String> =
                names.iter().map(|name| format!("{name} {:#018x}", 7)).collect();
            lines.push(format!("[panic] {}", values.join(" ")));
        }
        lines.push(LAST_LINE.to_owned());
        lines
    }

    /// Judges a log whose report is also on screen.
    fn judge(expected: &ExpectedFault, serial: Vec<String>) -> Result<(), String> {
        let mut screen = vec!["MarrowOS 0.1.0".to_owned()];
        screen.extend(
            serial.iter().filter(|line| line.starts_with("[panic]") && *line != LAST_LINE).cloned(),
        );
        screen.push(String::new());
        check(expected, &Evidence { serial, screen })
    }

    /// Judges a passing log after `change`, which must make it fail.
    fn error_after(hit: Hit, change: impl FnOnce(&mut Vec<String>)) -> String {
        let mut serial = passing_serial();
        change(&mut serial);
        judge(&expected(hit), serial).unwrap_err()
    }

    #[test]
    fn a_program_is_told_from_the_kernel_by_its_registers() {
        let check = |rip, cs, r15| check_program(&[("rip", rip), ("cs", cs), ("r15", r15)], 7);
        assert_eq!(check(IMAGE_START, 0x33, 7), Ok(()));
        assert!(check(IMAGE_END, 0x33, 7).is_err());
        assert!(check(IMAGE_START, 0x08, 7).is_err());
        assert!(check(IMAGE_START, 0x33, 8).is_err());
    }

    #[test]
    fn the_expected_fault_passes() {
        for hit in [Hit::Exact, Hit::SamePage, Hit::Execute] {
            assert_eq!(judge(&expected(hit), passing_serial()), Ok(()));
        }
        let mut serial = passing_serial();
        serial.insert(REPORT_START, String::new());
        serial.push(String::new());
        assert_eq!(judge(&expected(Hit::Exact), serial), Ok(()));
    }

    #[test]
    fn a_missing_fault_fails() {
        let error = error_after(Hit::Exact, |serial| serial.truncate(REPORT_START));
        assert_eq!(error, "no fault was reported");
    }

    #[test]
    fn a_passed_test_fails_a_fault_case() {
        let error = error_after(Hit::Exact, |serial| {
            serial.insert(REPORT_START, "[info] test passed: stack-overflow".to_owned());
        });
        assert_eq!(error, "the test passed instead of faulting");
    }

    #[test]
    fn a_different_exception_or_error_code_fails() {
        for other in [
            "[panic] exception 13 (general protection fault), error code 0x2",
            "[panic] exception 14 (page fault), error code 0x3",
            "[panic] exception 14 (page fault), error code 0x20",
            "[panic] src/main.rs:1:1: boom",
        ] {
            let error = error_after(Hit::Exact, |serial| serial[REPORT_START] = other.to_owned());
            assert!(error.starts_with(&format!("the guest reported {other:?}, not")), "{error}");
        }
    }

    #[test]
    fn an_error_line_fails_wherever_it_is() {
        for position in 0..=passing_serial().len() {
            let error = error_after(Hit::Exact, |serial| {
                serial.insert(position, "[error] disk".to_owned());
            });
            assert!(error.contains("\"[error] disk\""), "at {position}: {error}");
        }
    }

    #[test]
    fn a_second_fault_fails() {
        let error = error_after(Hit::Exact, |serial| {
            let report = serial[REPORT_START..].to_vec();
            serial.extend(report);
        });
        assert!(error.ends_with("follows the end of the report"), "{error}");
        let error = error_after(Hit::Exact, |serial| {
            serial.insert(CR2_LINE, "[panic] exception 8 (double fault), error code 0x0".into());
        });
        assert!(error.contains("does not list the registers"), "{error}");
    }

    #[test]
    fn a_reboot_fails() {
        let restart = "[info] MarrowOS 0.1.0";
        let error = error_after(Hit::Exact, |serial| serial.insert(0, restart.to_owned()));
        assert_eq!(error, "the kernel started 2 times");
        let error = error_after(Hit::Exact, |serial| serial.push("[loader] start".to_owned()));
        assert!(error.ends_with("follows the end of the report"), "{error}");
    }

    #[test]
    fn an_incomplete_report_fails_wherever_it_stops() {
        for length in REPORT_START + 1..passing_serial().len() {
            let error = error_after(Hit::Exact, |serial| serial.truncate(length));
            assert!(error.starts_with("the report ends before"), "{length} lines: {error}");
        }
    }

    #[test]
    fn a_malformed_register_line_fails() {
        let good = cr2_line(TARGET, TARGET);
        for bad in [
            good.replace("cr3", "cr4"),
            good.replace("0x0000000000001000", "0x1000"),
            good.clone() + " rax 0x0000000000000000",
            good.replace(" rip", ""),
        ] {
            let error = error_after(Hit::Exact, |serial| serial[CR2_LINE] = bad);
            assert!(error.contains("does not list the registers"), "{error}");
        }
    }

    #[test]
    fn cr2_must_match_the_target() {
        let error_with_cr2 =
            |hit, cr2| error_after(hit, |serial| serial[CR2_LINE] = cr2_line(cr2, TARGET));
        assert!(error_with_cr2(Hit::Exact, TARGET + 1).starts_with("cr2 is"));
        assert!(error_with_cr2(Hit::Execute, TARGET + 1).starts_with("cr2 is"));
        assert!(error_with_cr2(Hit::SamePage, TARGET - 1).starts_with("cr2 is"));
        assert!(error_with_cr2(Hit::SamePage, TARGET + PAGE_SIZE).starts_with("cr2 is"));

        let mut serial = passing_serial();
        serial[CR2_LINE] = cr2_line(TARGET + PAGE_SIZE - 1, 0);
        assert_eq!(judge(&expected(Hit::SamePage), serial), Ok(()));
    }

    #[test]
    fn rip_must_match_only_when_the_target_is_executed() {
        let line = cr2_line(TARGET, TARGET + 1);
        let error = error_after(Hit::Execute, |serial| serial[CR2_LINE] = line.clone());
        assert!(error.starts_with("rip is"), "{error}");
        let mut serial = passing_serial();
        serial[CR2_LINE] = line;
        assert_eq!(judge(&expected(Hit::Exact), serial), Ok(()));
    }

    #[test]
    fn the_target_must_be_announced_once_and_lie_in_its_range() {
        let error = error_after(Hit::Exact, |serial| drop(serial.remove(2)));
        assert_eq!(error, "the test did not announce exactly one target");
        let error = error_after(Hit::Exact, |serial| serial.insert(2, serial[2].clone()));
        assert_eq!(error, "the test did not announce exactly one target");
        let error = error_after(Hit::Exact, |serial| {
            serial[2] = format!("[test] stack-overflow: target {:#018x}", RANGE.end);
            serial[CR2_LINE] = cr2_line(RANGE.end, 0);
        });
        assert!(error.starts_with("the target 0xffffd00000100000 is not in"), "{error}");
    }

    #[test]
    fn the_screen_must_show_the_whole_report() {
        let serial = passing_serial();
        let mut screen = serial[REPORT_START..serial.len() - 1].to_vec();
        screen.remove(4);
        let error = check(&expected(Hit::Exact), &Evidence { serial, screen }).unwrap_err();
        assert_eq!(error, "the screen does not show the whole report");
    }

    #[test]
    fn a_nested_exception_needs_its_own_end_line_and_no_screen() {
        let nested = ExpectedFault::ExceptionWhileReporting {
            description: DESCRIPTION,
            target: Target { range: RANGE, hit: Hit::SamePage },
        };
        let judge_serial = |serial: Vec<String>, expected: &ExpectedFault| {
            check(expected, &Evidence { serial, screen: Vec::new() })
        };
        let mut serial = passing_serial();
        let error = judge_serial(serial.clone(), &nested).unwrap_err();
        assert!(error.contains("not \"[panic] halted while reporting\""), "{error}");

        *serial.last_mut().unwrap() = NESTED_LAST_LINE.to_owned();
        assert_eq!(judge_serial(serial.clone(), &nested), Ok(()));
        assert!(judge_serial(serial.clone(), &expected(Hit::SamePage)).is_err());

        serial[CR2_LINE] = cr2_line(TARGET + PAGE_SIZE, TARGET);
        let error = judge_serial(serial.clone(), &nested).unwrap_err();
        assert!(error.starts_with("cr2 is"), "{error}");

        serial.insert(REPORT_START, "[panic] kernel/src/a.rs:12:5: first".to_owned());
        let error = judge_serial(serial, &nested).unwrap_err();
        assert!(error.contains("a.rs:12:5"), "{error}");
    }

    #[test]
    fn a_panic_needs_a_location_its_message_and_the_end_line() {
        let expected = ExpectedFault::Panic { message: "the lock" };
        let judge_lines = |lines: &[&str]| {
            let mut serial = vec!["[info] MarrowOS 0.1.0".to_owned()];
            serial.extend(lines.iter().map(|&line| line.to_owned()));
            judge(&expected, serial)
        };
        let good = "[panic] kernel/src/a.rs:12:5: the lock";
        assert_eq!(judge_lines(&[good, LAST_LINE]), Ok(()));
        for other in [
            "[panic] kernel/src/a.rs:12:5: not the lock",
            "[panic] the lock",
            "[panic] exception 14 (page fault), error code 0x2",
        ] {
            let error = judge_lines(&[other, LAST_LINE]).unwrap_err();
            assert!(error.contains("not a panic with"), "{error}");
        }
        assert!(judge_lines(&[good]).unwrap_err().starts_with("the report ends before"));
        let error = judge_lines(&[good, LAST_LINE, good]).unwrap_err();
        assert!(error.ends_with("follows the end of the report"), "{error}");
    }
}
