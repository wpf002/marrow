//! The QEMU test cases. Each one boots a fresh copy of the image.

use std::time::Duration;

use crate::harness::{Evidence, TestCase};

const BOOT_COMPLETE: &str = "[info] boot complete";
const LOADER_PREFIX: &str = "[loader] ";
const KERNEL_PREFIX: &str = "[info] ";
/// The kernel takes its version from the same workspace.
const SCREEN_TITLE: &str = concat!("MarrowOS ", env!("CARGO_PKG_VERSION"));
const SCREEN_COMPLETE: &str = "Boot Complete";

pub const ALL: &[TestCase] = &[TestCase {
    name: "boot",
    // The guest is emulated instruction by instruction on hosts that are not x86.
    time_limit: Duration::from_secs(180),
    completion_line: BOOT_COMPLETE,
    check: check_boot,
}];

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
}
