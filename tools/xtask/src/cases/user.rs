//! The cases that run user programs.

use std::collections::BTreeMap;

use abi::limits::LOG_BYTES;
use usertests::{Access, BYTES_PER_LINE, Kind, PAGE_CROSSING_TEXT, spinner};

use super::{DEFAULT_MEMORY, check_case, fault_case};
use crate::evidence::Evidence;
use crate::fault::ExpectedFault;
use crate::harness::{Expectation, NmiMoment, TestCase};

/// A CPU without the protections that would hide a missing check in the kernel.
const OLD_CPU: &str = "max,smep=off,smap=off,umip=off";
const OLD_CPU_PROTECTIONS: &str = "[info] protections: WP NXE";

const PROGRAM_PREFIX: &str = "[user] ";
const KILL_PREFIX: &str = "[info] process ";
const KILL_SEPARATOR: &str = ") killed: ";
/// How a program announces the end that it expects.
const ANNOUNCEMENT_PREFIX: &str = "exception ";

/// Mirrored in `kernel/src/guest_tests/user_access.rs`: nine addresses in the kernel, page 0, the
/// end of user memory and two that aren't canonical. The guard adds one of its own.
const VIOLATED_ADDRESSES: usize = 14;
/// Mirrored there as well: the processes that all fail at the same time.
const CONCURRENT_VIOLATIONS: usize = 160;

pub const ALL: &[TestCase] = &[
    user_case("user-exit", "[info] test passed: user-exit", |evidence| check_ends(evidence, 1)),
    user_case("user-pointers", POINTERS_PASSED, check_pointers),
    user_case("user-isolation", ISOLATION_PASSED, |evidence| check_isolation(evidence, true)),
    user_case("user-entry", ENTRY_PASSED, |evidence| check_ends(evidence, 1)),
    user_case("user-preemption", "[info] test passed: user-preemption", check_no_kills),
    user_case("user-registers", "[info] test passed: user-registers", check_no_kills),
    user_case("user-elf", "[info] test passed: user-elf", check_no_kills),
    // Six kills in each of the 13 rounds with waits, and one in each of the 12 without.
    user_case("user-leaks", "[info] test passed: user-leaks", |evidence| check_ends(evidence, 90)),
    user_case("user-storm", "[info] test passed: user-storm", check_storm),
    user_case("user-limits", "[info] test passed: user-limits", check_no_kills),
    user_case("user-fuzz", FUZZ_PASSED, check_no_kills),
    old_cpu_case("user-pointers-old-cpu", "user-pointers", POINTERS_PASSED, check_pointers),
    old_cpu_case("user-isolation-old-cpu", "user-isolation", ISOLATION_PASSED, |evidence| {
        check_isolation(evidence, false)
    }),
    old_cpu_case("user-entry-old-cpu", "user-entry", ENTRY_PASSED, |evidence| {
        check_ends(evidence, 1)
    }),
    old_cpu_case("user-fuzz-old-cpu", "user-fuzz", FUZZ_PASSED, check_no_kills),
    TestCase {
        nmi_after: Some(NmiMoment::LineInUserMode("[user] 1 spinner: spinning")),
        ..fault_case(
            "user-nmi",
            ExpectedFault::ExceptionInProgram {
                description: &["exception 2 (non-maskable interrupt), error code 0x0"],
                r15: spinner::PATTERN,
            },
        )
    },
];

const POINTERS_PASSED: &str = "[info] test passed: user-pointers";
const ISOLATION_PASSED: &str = "[info] test passed: user-isolation";
const ENTRY_PASSED: &str = "[info] test passed: user-entry";
const FUZZ_PASSED: &str = "[info] test passed: user-fuzz";

pub type Check = fn(&Evidence) -> Result<(), String>;

/// A case that runs the guest test of the same name.
pub const fn user_case(name: &'static str, passed: &'static str, check: Check) -> TestCase {
    TestCase {
        expectation: Expectation::Completion { line: passed, check },
        ..check_case(name, name, passed, DEFAULT_MEMORY)
    }
}

pub const fn old_cpu_case(
    name: &'static str,
    guest_test: &'static str,
    passed: &'static str,
    check: Check,
) -> TestCase {
    TestCase {
        cpu: OLD_CPU,
        required_line: Some(OLD_CPU_PROTECTIONS),
        expectation: Expectation::Completion { line: passed, check },
        ..check_case(name, guest_test, passed, DEFAULT_MEMORY)
    }
}

/// `process id program` and the text after the separator.
type Ends<'a> = BTreeMap<(&'a str, &'a str), &'a str>;

pub fn check_no_kills(evidence: &Evidence) -> Result<(), String> {
    check_ends(evidence, 0)
}

/// The kernel must have ended `count` processes, each for exactly the reason that its program has
/// announced.
fn check_ends(evidence: &Evidence, count: usize) -> Result<(), String> {
    let announced = collect(evidence, |line| {
        let (id, text) = line.strip_prefix(PROGRAM_PREFIX)?.split_once(' ')?;
        let (program, text) = text.split_once(": ")?;
        text.starts_with(ANNOUNCEMENT_PREFIX).then_some(((id, program), text))
    })?;
    let killed = collect(evidence, |line| {
        let (process, reason) = line.strip_prefix(KILL_PREFIX)?.split_once(KILL_SEPARATOR)?;
        Some((process.split_once(" (")?, reason))
    })?;
    for (process, reason) in &killed {
        if announced.get(process) != Some(reason) {
            let expected = announced.get(process);
            return Err(format!("{process:?} was killed for {reason:?}, not {expected:?}"));
        }
    }
    if let Some((process, reason)) =
        announced.iter().find(|(process, _)| !killed.contains_key(*process))
    {
        return Err(format!("{process:?} wasn't killed for {reason:?}"));
    }
    if killed.len() == count {
        Ok(())
    } else {
        Err(format!("{} processes were killed, not {count}", killed.len()))
    }
}

fn collect<'a>(
    evidence: &'a Evidence,
    parse: impl Fn(&'a str) -> Option<((&'a str, &'a str), &'a str)>,
) -> Result<Ends<'a>, String> {
    let mut ends = Ends::new();
    for (process, text) in evidence.serial.iter().filter_map(|line| parse(line)) {
        if ends.insert(process, text).is_some() {
            return Err(format!("{process:?} appears twice"));
        }
    }
    Ok(ends)
}

/// Nobody waits for most of these processes, so only the log tells how they ended. Each may be
/// killed only by one of the two exceptions that `storm` causes on purpose, and none may panic.
fn check_storm(evidence: &Evidence) -> Result<(), String> {
    const PANIC: &str = " storm: panic at ";
    const INTENDED_REASONS: [&str; 2] = [
        "exception 6 (invalid opcode), error code 0x0, rip ",
        "exception 14 (page fault), error code 0x4, address 0x0000000000000000, rip ",
    ];
    let is_wrong = |line: &&String| {
        let is_panic = line.starts_with(PROGRAM_PREFIX) && line.contains(PANIC);
        let reason =
            line.strip_prefix(KILL_PREFIX).and_then(|line| line.split_once(KILL_SEPARATOR));
        is_panic
            || reason.is_some_and(|(_, reason)| {
                !INTENDED_REASONS.iter().any(|intended| reason.starts_with(intended))
            })
    };
    match evidence.serial.iter().find(is_wrong) {
        Some(line) => Err(format!("a process of the storm failed: {line:?}")),
        None => Ok(()),
    }
}

fn check_isolation(evidence: &Evidence, has_umip: bool) -> Result<(), String> {
    let kinds = Kind::ALL.iter().filter(|kind| has_umip || !kind.needs_umip()).count();
    check_ends(evidence, kinds + VIOLATED_ADDRESSES * Access::ALL.len() + CONCURRENT_VIOLATIONS)
}

/// The lines that `pointers` logs at its end, in which every unprintable byte is replaced.
fn check_pointers(evidence: &Evidence) -> Result<(), String> {
    check_no_kills(evidence)?;
    let texts: Vec<&str> = evidence
        .serial
        .iter()
        .filter_map(|line| line.strip_prefix(PROGRAM_PREFIX)?.split_once(" pointers: "))
        .map(|(_, text)| text)
        .skip_while(|text| *text != PAGE_CROSSING_TEXT)
        .collect();
    let bytes: Vec<u8> = (0..=u8::MAX).collect();
    let mut expected = vec![PAGE_CROSSING_TEXT.to_owned()];
    expected.extend(bytes.chunks(BYTES_PER_LINE).map(|line| {
        let is_printable = |byte: u8| (0x20..=0x7e).contains(&byte);
        line.iter().map(|&byte| if is_printable(byte) { byte as char } else { '?' }).collect()
    }));
    expected.extend([
        "?[error] forged??[panic] forged".to_owned(),
        String::new(),
        "x".repeat(LOG_BYTES),
    ]);
    if texts == expected {
        Ok(())
    } else {
        Err(format!("the program's lines are {texts:?}, not {expected:?}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANNOUNCED: &str = "[user] 7 violator: exception 14 (page fault), error code 0x4, \
        address 0x0000000000001000, rip 0x0000000000400010";
    const KILLED: &str = "[info] process 7 (violator) killed: exception 14 (page fault), \
        error code 0x4, address 0x0000000000001000, rip 0x0000000000400010";

    fn check(lines: &[&str], count: usize) -> Result<(), String> {
        let serial = lines.iter().map(|&line| line.to_owned()).collect();
        check_ends(&Evidence { serial, screen: Vec::new() }, count)
    }

    #[test]
    fn a_storm_allows_only_the_intended_ends() {
        let check = |line: &str| {
            check_storm(&Evidence { serial: vec![line.to_owned()], screen: Vec::new() })
        };
        let killed = |reason: &str| format!("[info] process 7 (storm) killed: {reason}, rip 0x40");
        let page_fault = "exception 14 (page fault), error code 0x4, address 0x0000000000000000";
        assert_eq!(check(&killed("exception 6 (invalid opcode), error code 0x0")), Ok(()));
        assert_eq!(check(&killed(page_fault)), Ok(()));
        assert!(check(&killed(&page_fault.replace("0x4", "0x5"))).is_err());
        assert!(check(&killed(&page_fault.replace("0x0000", "0x0010"))).is_err());
        assert!(check(&killed("exception 13 (general protection fault), error code 0x0")).is_err());
        assert!(
            check("[user] 7 storm: panic at user/src/bin/storm.rs:40: a start failed").is_err()
        );
    }

    #[test]
    fn every_kill_must_be_announced_and_exact() {
        assert_eq!(check(&["[user] 7 violator: hello", ANNOUNCED, KILLED], 1), Ok(()));
        assert_eq!(check(&["[user] 7 violator: hello"], 0), Ok(()));
        assert!(check(&[ANNOUNCED], 1).unwrap_err().contains("wasn't killed"));
        assert!(check(&[KILLED], 1).unwrap_err().contains("not None"));
        assert!(check(&[ANNOUNCED, KILLED], 2).unwrap_err().contains("1 processes"));
        assert!(check(&[ANNOUNCED, KILLED, KILLED], 1).unwrap_err().contains("twice"));
        for (from, to) in [("0x4,", "0x5,"), ("1000,", "1008,"), ("0010", "0011"), ("7 (", "8 (")] {
            assert!(check(&[ANNOUNCED, &KILLED.replacen(from, to, 1)], 1).is_err(), "{to}");
        }
    }
}
