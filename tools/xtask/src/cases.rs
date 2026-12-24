//! The QEMU test cases. Each one boots a fresh copy of an image.

use std::ops::Range;
use std::time::Duration;

use bootinfo::layout;

use crate::evidence::Evidence;
use crate::fault::{ExpectedFault, Hit, Target};
use crate::harness::{Expectation, TestCase};

const BOOT_COMPLETE: &str = "[info] boot complete";
const LOADER_PREFIX: &str = "[loader] ";
const KERNEL_PREFIX: &str = "[info] ";
/// The kernel takes its version from the same workspace.
const SCREEN_TITLE: &str = concat!("MarrowOS ", env!("CARGO_PKG_VERSION"));
const SCREEN_COMPLETE: &str = "Boot Complete";

const MEMORY_LINE_START: &str = "[info] memory ";
const MEMORY_LINE_UNIT: &str = " MiB usable";
/// What a 6 GiB machine must have at least, which shows that memory above 4 GiB is counted.
const LARGE_MACHINE_USABLE_MIB: u64 = 5 * 1024;

const DEFAULT_MEMORY: &str = "512M";
/// The guest is emulated instruction by instruction on hosts that are not x86.
const TIME_LIMIT: Duration = Duration::from_secs(180);

const KERNEL_STACKS: Range<u64> = layout::KERNEL_STACKS_BASE..layout::FRAMEBUFFER_BASE;
const KERNEL_IMAGE: Range<u64> = layout::KERNEL_IMAGE_BASE..u64::MAX;

pub const ALL: &[TestCase] = &[
    TestCase {
        name: "boot",
        guest_test: None,
        memory: DEFAULT_MEMORY,
        time_limit: TIME_LIMIT,
        expectation: Expectation::Completion { line: BOOT_COMPLETE, check: check_boot },
    },
    TestCase {
        name: "boot-6g",
        guest_test: None,
        memory: "6G",
        time_limit: TIME_LIMIT,
        expectation: Expectation::Completion { line: BOOT_COMPLETE, check: check_large_boot },
    },
    TestCase {
        name: "cpu-tables",
        guest_test: Some("cpu-tables"),
        memory: DEFAULT_MEMORY,
        time_limit: TIME_LIMIT,
        expectation: Expectation::Completion {
            line: "[info] test passed: cpu-tables",
            // The harness has already refused any error line.
            check: |_| Ok(()),
        },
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
    fault_case("panic-locked", ExpectedFault::Panic { message: "the outputs are locked" }),
];

/// A case that runs the guest test of the same name.
const fn fault_case(name: &'static str, expected: ExpectedFault) -> TestCase {
    TestCase {
        name,
        guest_test: Some(name),
        memory: DEFAULT_MEMORY,
        time_limit: TIME_LIMIT,
        expectation: Expectation::Fault(expected),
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
    for prefix in [LOADER_PREFIX, KERNEL_PREFIX] {
        if !evidence.serial.iter().any(|line| line.starts_with(prefix)) {
            return Err(format!("no serial line starts with {prefix:?}"));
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

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence(serial: &[&str], screen: &[&str]) -> Evidence {
        let owned = |lines: &[&str]| lines.iter().map(|&line| line.to_owned()).collect();
        Evidence { serial: owned(serial), screen: owned(screen) }
    }

    const SERIAL: [&str; 4] =
        ["BdsDxe: starting", "[loader] start", "[info] kernel", "[info] boot complete"];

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
        assert!(error(&SERIAL[..3], &screen).contains("last serial line"));
        assert!(error(&SERIAL, &[]).contains("no text rows"));
        assert!(error(&SERIAL, &["MarrowOS 0.1", "Boot Complete"]).contains("screen line 1"));
        assert!(error(&SERIAL, &["MarrowOS 0.1.0", "Boot Complete."]).contains("after the first"));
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
}
