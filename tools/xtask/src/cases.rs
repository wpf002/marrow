//! The QEMU test cases. Each one boots a fresh copy of an image.

mod devices;
mod files;
mod input;
mod network;
mod storage;
mod user;

use std::ops::Range;
use std::time::Duration;

use bootinfo::layout;

use crate::evidence::Evidence;
use crate::fault::{ExpectedFault, Hit, Target};
use crate::harness::{Expectation, TestCase};
use crate::qemu::{DEFAULT_CPU, DEFAULT_IMAGE_INTERFACE, DEFAULT_MACHINE};

const BOOT_COMPLETE: &str = "[info] boot complete";
const LOADER_PREFIX: &str = "[loader] ";
const KERNEL_PREFIX: &str = "[info] ";
/// The kernel takes its version from the same workspace.
const SCREEN_TITLE: &str = concat!("MarrowOS ", env!("CARGO_PKG_VERSION"));
/// The program that the kernel starts during boot is the first process.
const HELLO_LINE: &str = "[user] 1 hello: Hello from user space";
/// Follows once the kernel has started it from the root filesystem, not from its own image.
const PROGRAM_FILE_LINE: &str = "[info] process 1 runs /bin/hello from the root filesystem";
const SCREEN_COMPLETE: &str = "Boot Complete";

const MEMORY_LINE_START: &str = "[info] memory ";
const MEMORY_LINE_UNIT: &str = " MiB usable";
/// What a 6 GiB machine must have at least, which shows that memory above 4 GiB is counted.
const LARGE_MACHINE_USABLE_MIB: u64 = 5 * 1024;

const DEFAULT_MEMORY: &str = "512M";
/// Enough that the firmware puts RAM above the device memory below 4 GiB.
const LARGE_MEMORY: &str = "6G";
const MEMORY_STRESS_PASSED: &str = "[info] test passed: memory-stress";
const CONCURRENCY_PASSED: &str = "[info] test passed: concurrency";
/// The next two are mirrored in `kernel/src/guest_tests/threads_load.rs`.
const LOGGER_NAMES: [&str; 4] = ["ada", "bela", "cleo", "dora"];
const LINES_PER_LOGGER: usize = 40;
/// The machine has every optional protection, so the kernel must turn on all of them.
const ALL_PROTECTIONS: &str = "[info] protections: WP NXE SMEP SMAP UMIP";
/// The guest is emulated instruction by instruction on hosts that are not x86.
const TIME_LIMIT: Duration = Duration::from_secs(180);

const KERNEL_STACKS: Range<u64> = layout::KERNEL_STACKS_BASE..layout::FRAMEBUFFER_BASE;
/// Without the boot stack.
const THREAD_STACKS: Range<u64> = layout::BOOT_STACK_TOP..layout::FRAMEBUFFER_BASE;
const DIRECT_MAP: Range<u64> = layout::DIRECT_MAP_BASE..layout::KERNEL_HEAP_BASE;
const KERNEL_IMAGE: Range<u64> = layout::KERNEL_IMAGE_BASE..u64::MAX;

/// Every case, in the order in which they start.
pub fn all() -> impl Iterator<Item = &'static TestCase> {
    KERNEL_CASES
        .iter()
        .chain(user::ALL)
        .chain(devices::ALL)
        .chain(storage::ALL)
        .chain(files::ALL)
        .chain(input::ALL)
        .chain(network::ALL)
}

const KERNEL_CASES: &[TestCase] = &[
    boot_case("boot", check_boot),
    TestCase { memory: LARGE_MEMORY, ..boot_case("boot-6g", check_large_boot) },
    check_case("cpu-tables", "cpu-tables", "[info] test passed: cpu-tables", DEFAULT_MEMORY),
    check_case(
        "exception-stacks",
        "exception-stacks",
        "[info] test passed: exception-stacks",
        DEFAULT_MEMORY,
    ),
    check_case("lower-half", "lower-half", "[info] test passed: lower-half", DEFAULT_MEMORY),
    check_case("memory-stress", "memory-stress", MEMORY_STRESS_PASSED, DEFAULT_MEMORY),
    check_case("memory-stress-6g", "memory-stress", MEMORY_STRESS_PASSED, LARGE_MEMORY),
    TestCase {
        is_timed: true,
        ..check_case("timer-rate", "timer-rate", "[info] test passed: timer-rate", DEFAULT_MEMORY)
    },
    check_case("interrupts", "interrupts", "[info] test passed: interrupts", DEFAULT_MEMORY),
    fault_case(
        "fpu-use",
        ExpectedFault::Exception {
            description: &["exception 7 (device not available), error code 0x0"],
            target: None,
        },
    ),
    // QEMU can leave out the ACPI tables, but then its UEFI firmware hangs before it starts the
    // loader. So the guest hides them from itself.
    TestCase {
        expectation: Expectation::Error {
            line: "[error] can't start the timer: the firmware reported no ACPI root pointer",
        },
        ..check_case("no-acpi", "no-acpi", "", DEFAULT_MEMORY)
    },
    fault_case(
        "page-fault",
        ExpectedFault::Exception {
            description: &[
                "exception 14 (page fault), error code 0x0",
                "page fault: read from an unmapped page",
            ],
            target: Some(Target { range: KERNEL_STACKS, hit: Hit::Exact }),
        },
    ),
    fault_case(
        "text-write",
        ExpectedFault::Exception {
            description: &[
                "exception 14 (page fault), error code 0x3",
                "page fault: write to a protected page",
            ],
            target: Some(Target { range: KERNEL_IMAGE, hit: Hit::Exact }),
        },
    ),
    fault_case(
        "text-alias-write",
        ExpectedFault::Exception {
            description: &[
                "exception 14 (page fault), error code 0x3",
                "page fault: write to a protected page",
            ],
            target: Some(Target { range: DIRECT_MAP, hit: Hit::Exact }),
        },
    ),
    fault_case(
        "nx-execute",
        ExpectedFault::Exception {
            description: &[
                "exception 14 (page fault), error code 0x11",
                "page fault: execute from a protected page",
            ],
            target: Some(Target { range: KERNEL_IMAGE, hit: Hit::Execute }),
        },
    ),
    fault_case(
        "stack-overflow",
        ExpectedFault::Exception {
            description: &[
                "exception 14 (page fault), error code 0x2",
                "page fault: write to an unmapped page",
            ],
            target: Some(Target { range: KERNEL_STACKS, hit: Hit::SamePage }),
        },
    ),
    fault_case(
        "panic-without-stack",
        ExpectedFault::ExceptionWhileReporting {
            description: &[
                "exception 14 (page fault), error code 0x2",
                "page fault: write to an unmapped page",
            ],
            target: Target { range: KERNEL_STACKS, hit: Hit::SamePage },
        },
    ),
    fault_case(
        "double-fault",
        ExpectedFault::Exception {
            description: &["exception 8 (double fault), error code 0x0"],
            // The page fault that could not be delivered has set cr2.
            target: Some(Target { range: KERNEL_STACKS, hit: Hit::Exact }),
        },
    ),
    fault_case(
        "nmi",
        ExpectedFault::Exception {
            description: &["exception 2 (non-maskable interrupt), error code 0x0"],
            target: None,
        },
    ),
    // Shows that NMIs from the host arrive, which every fault case relies on after its report.
    TestCase {
        nmi_after: Some("[test] host-nmi: waiting"),
        ..fault_case(
            "host-nmi",
            ExpectedFault::Exception {
                description: &["exception 2 (non-maskable interrupt), error code 0x0"],
                target: None,
            },
        )
    },
    fault_case("panic-locked", ExpectedFault::Panic { message: "the outputs are locked" }),
    check_case("preemption", "preemption", "[info] test passed: preemption", DEFAULT_MEMORY),
    check_case(
        "deferred-switch",
        "deferred-switch",
        "[info] test passed: deferred-switch",
        DEFAULT_MEMORY,
    ),
    check_case(
        "register-preservation",
        "register-preservation",
        "[info] test passed: register-preservation",
        DEFAULT_MEMORY,
    ),
    TestCase {
        is_timed: true,
        ..check_case("sleep", "sleep", "[info] test passed: sleep", DEFAULT_MEMORY)
    },
    check_case("wait-queue", "wait-queue", "[info] test passed: wait-queue", DEFAULT_MEMORY),
    check_case("thread-churn", "thread-churn", "[info] test passed: thread-churn", DEFAULT_MEMORY),
    TestCase {
        expectation: Expectation::Completion {
            line: CONCURRENCY_PASSED,
            check: check_concurrent_lines,
        },
        ..check_case("concurrency", "concurrency", CONCURRENCY_PASSED, DEFAULT_MEMORY)
    },
    fault_case(
        "thread-stack-overflow",
        ExpectedFault::Exception {
            description: &[
                "exception 14 (page fault), error code 0x2",
                "page fault: write to an unmapped page",
            ],
            target: Some(Target { range: THREAD_STACKS, hit: Hit::SamePage }),
        },
    ),
    fault_case("thread-panic", ExpectedFault::Panic { message: "a thread gives up" }),
    check_case(
        "user-copy-race",
        "user-copy-race",
        "[info] test passed: user-copy-race",
        DEFAULT_MEMORY,
    ),
    check_case(
        "overlapping-faults",
        "overlapping-faults",
        "[info] test passed: overlapping-faults",
        DEFAULT_MEMORY,
    ),
    check_case(
        "shared-kernel-half",
        "shared-kernel-half",
        "[info] test passed: shared-kernel-half",
        DEFAULT_MEMORY,
    ),
    check_case("kernel-entry", "kernel-entry", "[info] test passed: kernel-entry", DEFAULT_MEMORY),
];

/// A case that boots the released image in the default machine.
const fn boot_case(name: &'static str, check: fn(&Evidence) -> Result<(), String>) -> TestCase {
    TestCase {
        name,
        guest_test: None,
        machine: DEFAULT_MACHINE,
        cpu: DEFAULT_CPU,
        memory: DEFAULT_MEMORY,
        image_interface: DEFAULT_IMAGE_INTERFACE,
        rig: None,
        earlier_boots: &[],
        time_limit: TIME_LIMIT,
        is_timed: false,
        nmi_after: None,
        required_line: None,
        warnings: &[],
        expectation: Expectation::Completion { line: BOOT_COMPLETE, check },
    }
}

/// A case whose guest test logs `passed` at the end.
const fn check_case(
    name: &'static str,
    guest_test: &'static str,
    passed: &'static str,
    memory: &'static str,
) -> TestCase {
    TestCase {
        guest_test: Some(guest_test),
        memory,
        // The harness has already refused any error line.
        expectation: Expectation::Completion { line: passed, check: |_| Ok(()) },
        ..boot_case(name, check_boot)
    }
}

/// A case that runs the guest test of the same name.
const fn fault_case(name: &'static str, expected: ExpectedFault) -> TestCase {
    TestCase {
        guest_test: Some(name),
        expectation: Expectation::Fault(expected),
        ..boot_case(name, check_boot)
    }
}

fn check_large_boot(evidence: &Evidence) -> Result<(), String> {
    check_boot(evidence)?;
    let usable = evidence.serial.iter().find_map(|line| usable_mib(line));
    let usable = usable.ok_or("no serial line gives the usable memory")?;
    if usable > LARGE_MACHINE_USABLE_MIB {
        Ok(())
    } else {
        Err(format!("only {usable} MiB are usable, not more than {LARGE_MACHINE_USABLE_MIB}"))
    }
}

fn usable_mib(line: &str) -> Option<u64> {
    let (number, _) = line.strip_prefix(MEMORY_LINE_START)?.split_once(MEMORY_LINE_UNIT)?;
    number.parse().ok()
}

fn check_boot(evidence: &Evidence) -> Result<(), String> {
    check_boot_lines(evidence, &[(PROGRAM_FILE_LINE, 1), (HELLO_LINE, 1)])
}

/// The kernel has the program in its own image for this case.
fn check_boot_without_root(evidence: &Evidence) -> Result<(), String> {
    check_boot_lines(evidence, &[(PROGRAM_FILE_LINE, 0), (HELLO_LINE, 1)])
}

fn check_boot_with_damaged_program(evidence: &Evidence) -> Result<(), String> {
    check_boot_lines(evidence, &[(PROGRAM_FILE_LINE, 0), (HELLO_LINE, 0)])
}

/// Only the program's own output is missing.
fn check_boot_with_bad_program(evidence: &Evidence) -> Result<(), String> {
    check_boot_lines(evidence, &[(PROGRAM_FILE_LINE, 1), (HELLO_LINE, 0)])
}

/// Each of the lines must be on serial as often as its number says.
fn check_boot_lines(evidence: &Evidence, expected: &[(&str, usize)]) -> Result<(), String> {
    for prefix in [LOADER_PREFIX, KERNEL_PREFIX] {
        if !evidence.serial.iter().any(|line| line.starts_with(prefix)) {
            return Err(format!("no serial line starts with {prefix:?}"));
        }
    }
    if !evidence.serial.iter().any(|line| line == ALL_PROTECTIONS) {
        return Err(format!("no serial line is {ALL_PROTECTIONS:?}"));
    }
    for &(expected, expected_count) in expected {
        let count = evidence.serial.iter().filter(|line| *line == expected).count();
        if count != expected_count {
            return Err(format!("{count} serial lines are {expected:?}, not {expected_count}"));
        }
    }
    let last_line = evidence.serial.iter().rfind(|line| !line.is_empty());
    if last_line.is_none_or(|line| line != BOOT_COMPLETE) {
        return Err(format!("the last serial line is {last_line:?}, not {BOOT_COMPLETE:?}"));
    }
    let (title, rest) = evidence.screen.split_first().ok_or("the screen has no text rows")?;
    if title != SCREEN_TITLE {
        return Err(format!("screen line 1 is {title:?}, not {SCREEN_TITLE:?}"));
    }
    if !rest.iter().any(|line| line == SCREEN_COMPLETE) {
        return Err(format!("no screen line after the first is {SCREEN_COMPLETE:?}"));
    }
    Ok(())
}

/// Every line of every logging thread must be there once and unbroken, in the thread's order.
fn check_concurrent_lines(evidence: &Evidence) -> Result<(), String> {
    const PREFIX: &str = "[info] concurrency: ";
    let mut next_lines = [0; LOGGER_NAMES.len()];
    // Also finds a line that another one has run into.
    for line in evidence.serial.iter().filter(|line| line.contains("concurrency: ")) {
        let is_next = |(name, next): (&str, &usize)| {
            *line
                == format!("{PREFIX}{name} logs line {next} of {LINES_PER_LOGGER}, and it is whole")
        };
        let logger = LOGGER_NAMES.into_iter().zip(&next_lines).position(is_next);
        next_lines[logger.ok_or_else(|| format!("{line:?} is broken or out of order"))?] += 1;
    }
    if next_lines == [LINES_PER_LOGGER; LOGGER_NAMES.len()] {
        Ok(())
    } else {
        Err(format!("the threads {LOGGER_NAMES:?} logged {next_lines:?} lines"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence(serial: &[&str], screen: &[&str]) -> Evidence {
        let owned = |lines: &[&str]| lines.iter().map(|&line| line.to_owned()).collect();
        Evidence { serial: owned(serial), screen: owned(screen) }
    }

    const SERIAL: [&str; 7] = [
        "BdsDxe: starting",
        "[loader] start",
        "[info] kernel",
        "[info] protections: WP NXE SMEP SMAP UMIP",
        "[info] process 1 runs /bin/hello from the root filesystem",
        "[user] 1 hello: Hello from user space",
        "[info] boot complete",
    ];

    #[test]
    fn a_full_boot_passes() {
        let screen = ["MarrowOS 0.1.0", "", "Boot Complete", ""];
        assert_eq!(check_boot(&evidence(&SERIAL, &screen)), Ok(()));
    }

    #[test]
    fn each_missing_piece_fails() {
        let screen = ["MarrowOS 0.1.0", "Boot Complete"];
        let error =
            |serial: &[&str], screen: &[&str]| check_boot(&evidence(serial, screen)).unwrap_err();
        assert!(error(&SERIAL[2..], &screen).contains("\"[loader] \""));
        assert!(error(&SERIAL[..2], &screen).contains("\"[info] \""));
        assert!(error(&SERIAL[..3], &screen).contains("protections"));
        assert!(error(&SERIAL[..4], &screen).contains("0 serial lines are"));
        assert!(error(&SERIAL[..5], &screen).contains("0 serial lines are"));
        assert!(error(&SERIAL[..6], &screen).contains("last serial line"));
        assert!(error(&SERIAL, &[]).contains("no text rows"));
        assert!(error(&SERIAL, &["MarrowOS 0.1", "Boot Complete"]).contains("screen line 1"));
        assert!(error(&SERIAL, &["MarrowOS 0.1.0", "Boot Complete."]).contains("after the first"));
    }

    #[test]
    fn a_boot_without_the_file_must_not_claim_to_have_it() {
        let screen = ["MarrowOS 0.1.0", "Boot Complete"];
        let with_file = evidence(&SERIAL, &screen);
        let mut serial = SERIAL.to_vec();
        serial.remove(4);
        let with_own_program = evidence(&serial, &screen);
        serial.remove(4);
        let without_program = evidence(&serial, &screen);
        assert!(check_boot_without_root(&with_file).is_err());
        assert_eq!(check_boot_without_root(&with_own_program), Ok(()));
        assert!(check_boot_with_damaged_program(&with_own_program).is_err());
        assert_eq!(check_boot_with_damaged_program(&without_program), Ok(()));
        assert!(check_boot_with_bad_program(&with_file).is_err());
        assert!(check_boot_with_bad_program(&without_program).is_err());
        let mut serial = SERIAL.to_vec();
        serial.remove(5);
        assert_eq!(check_boot_with_bad_program(&evidence(&serial, &screen)), Ok(()));
    }

    #[test]
    fn a_large_machine_must_report_its_memory() {
        let screen = ["MarrowOS 0.1.0", "Boot Complete"];
        let check = |memory_line: &str| {
            let mut serial = SERIAL.to_vec();
            serial.insert(3, memory_line);
            check_large_boot(&evidence(&serial, &screen))
        };
        assert_eq!(check("[info] memory 5121 MiB usable, 9 regions"), Ok(()));
        assert!(check("[info] memory 5120 MiB usable, 9 regions").unwrap_err().contains("5120"));
        assert!(check("[info] memory").unwrap_err().contains("no serial line"));
    }

    #[test]
    fn concurrent_lines_must_be_complete_and_whole() {
        let mut lines = Vec::new();
        for number in 0..LINES_PER_LOGGER {
            for name in LOGGER_NAMES {
                lines.push(format!(
                    "[info] concurrency: {name} logs line {number} of 40, and it is whole"
                ));
            }
        }
        let check = |lines: &[String]| {
            check_concurrent_lines(&Evidence { serial: lines.to_vec(), screen: Vec::new() })
        };
        assert_eq!(check(&lines), Ok(()));
        assert!(check(&lines[..lines.len() - 1]).unwrap_err().contains("[40, 40, 40, 39]"));
        assert!(check(&lines[1..]).unwrap_err().contains("ada logs line 1 "));
        let mut mixed = lines.clone();
        mixed[7].insert_str(30, "[info] ");
        assert!(check(&mixed).unwrap_err().contains("broken"));
        lines.insert(4, lines[0].clone());
        assert!(check(&lines).unwrap_err().contains("ada logs line 0 "));
    }
}
