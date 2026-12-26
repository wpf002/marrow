//! What the machine shows after the boot, with a good `/bin/init` and without one.

use super::super::files::root_disk::{
    break_program, break_volume, erase_superblocks, remove_program, replace_program_kind,
    replace_program_start,
};
use super::super::files::{DAMAGE_WARNING, DamagedDisk, NVME_DEVICE, NVME_INTERFACE, RootDisk};
use super::super::{SCREEN_COMPLETE, await_prompt, boot_case, check_boot, check_boot_lines};
use super::{UNDEFINED_INSTRUCTION, session_disk};
use crate::evidence::Evidence;
use crate::guest::session::INIT_LINE;
use crate::harness::{DISK_FILE, Expectation, TestCase};

/// Calls `Exit` with the code 7.
const EXIT_WITH_SEVEN: [u8; 9] = [0xbf, 7, 0, 0, 0, 0x31, 0xc0, 0x0f, 0x05];

pub const NO_ROOT_ERROR: &str =
    "[error] can't start /bin/init, so there is no shell: there is no root filesystem";
const CRASH_LINE: &str = "[info] process 1 (init) killed: exception 6 (invalid opcode), \
                          error code 0x0, rip 0x0000000000400000";
const ERROR_PREFIX: &str = "[error] ";

pub const ALL: &[TestCase] = &[
    TestCase {
        rig: Some(|directory| {
            let disk = RootDisk::new(directory, |_, _| Ok(()));
            Ok(Box::new(RootDisk { arguments: NVME_DEVICE, exercise: await_prompt, ..disk }))
        }),
        image_interface: NVME_INTERFACE,
        ..boot_case("boot-nvme", check_boot)
    },
    TestCase {
        rig: Some(|directory| DamagedDisk::damaged_by(directory, break_volume, await_prompt)),
        warnings: &[DAMAGE_WARNING],
        ..boot_case("boot-damaged-root", check_boot)
    },
    TestCase {
        rig: Some(|directory| DamagedDisk::damaged_by(directory, erase_superblocks, |_| Ok(()))),
        warnings: &["no root filesystem: can't mount sata0, partition 2: "],
        ..boot_without_init("boot-without-root", NO_ROOT_ERROR)
    },
    TestCase {
        rig: Some(|directory| {
            remove_program(&directory.join(DISK_FILE))?;
            session_disk(directory, |_| Ok(()))
        }),
        ..boot_without_init(
            "boot-missing-init",
            "[error] can't start /bin/init, so there is no shell: the file doesn't exist",
        )
    },
    TestCase {
        rig: Some(|directory| DamagedDisk::damaged_by(directory, break_program, |_| Ok(()))),
        ..boot_without_init(
            "boot-damaged-init",
            "[error] can't start /bin/init, so there is no shell: can't read the file: Corrupted",
        )
    },
    TestCase {
        rig: Some(|directory| {
            replace_program_kind(&directory.join(DISK_FILE))?;
            session_disk(directory, |_| Ok(()))
        }),
        ..boot_without_init(
            "boot-text-init",
            "[error] can't start /bin/init, so there is no shell: wrong magic [74, 65, 78, 74]",
        )
    },
    TestCase {
        rig: Some(|directory| {
            replace_program_start(&directory.join(DISK_FILE), &EXIT_WITH_SEVEN)?;
            session_disk(directory, |_| Ok(()))
        }),
        ..boot_with_ending_init(
            "boot-ending-init",
            |evidence| check_ending_init(evidence, &[]),
            "[error] /bin/init ended, so nothing starts a new shell: exit code 7",
        )
    },
    TestCase {
        rig: Some(|directory| {
            replace_program_start(&directory.join(DISK_FILE), &UNDEFINED_INSTRUCTION)?;
            session_disk(directory, |_| Ok(()))
        }),
        ..boot_with_ending_init(
            "boot-crashing-init",
            |evidence| check_ending_init(evidence, &[CRASH_LINE]),
            "[error] /bin/init ended, so nothing starts a new shell: exception 6 (invalid opcode)",
        )
    },
];

/// The kernel can't start `init`, and says why in `line`.
pub const fn boot_without_init(name: &'static str, line: &'static str) -> TestCase {
    let expectation = Expectation::Error { line, check: check_boot_without_init };
    TestCase { rig: None, expectation, ..boot_case(name, check_boot) }
}

const fn boot_with_ending_init(
    name: &'static str,
    check: fn(&Evidence) -> Result<(), String>,
    line: &'static str,
) -> TestCase {
    let expectation = Expectation::Error { line, check };
    TestCase { rig: None, expectation, ..boot_case(name, check_boot) }
}

fn check_boot_without_init(evidence: &Evidence) -> Result<(), String> {
    check_boot_lines(evidence, &[error_line(evidence)?])?;
    check_error_on_screen(evidence)
}

/// `between` is what the kernel logs between the start of `init` and the error.
fn check_ending_init(evidence: &Evidence, between: &[&str]) -> Result<(), String> {
    check_boot_lines(evidence, &[&[INIT_LINE], between, &[error_line(evidence)?]].concat())?;
    check_error_on_screen(evidence)
}

/// The harness has already compared the line.
fn error_line(evidence: &Evidence) -> Result<&str, String> {
    let line = evidence.serial.iter().find(|line| line.starts_with(ERROR_PREFIX));
    line.map(String::as_str).ok_or_else(|| "no serial line is an error".to_owned())
}

/// The message is the last text on the screen, on as many rows as it needs.
fn check_error_on_screen(evidence: &Evidence) -> Result<(), String> {
    let message = error_line(evidence)?.trim_start_matches(ERROR_PREFIX);
    let start = evidence.screen.iter().rposition(|line| line == SCREEN_COMPLETE);
    let after = start.map_or(&[][..], |start| &evidence.screen[start + 1..]);
    let text = after.join(" ");
    let squeezed = |text: &str| text.split_whitespace().collect::<String>();
    if squeezed(&text).ends_with(&squeezed(message)) {
        Ok(())
    } else {
        Err(format!("the screen doesn't end with {message:?}"))
    }
}
