//! Interprets the raw serial log, which also carries the firmware's terminal output.

const ESCAPE: char = '\u{1b}';
const FAILURE_PREFIXES: [&str; 4] = ["[panic]", "[error]", "[loader] error:", "[loader] panic:"];
const WARNING_PREFIX: &str = "[warning] ";

/// Splits the log into lines without terminal escape sequences and carriage returns. A last line
/// that is still being written is included.
pub fn lines(raw: &[u8]) -> Vec<String> {
    let text = strip_escapes(&String::from_utf8_lossy(raw));
    text.lines().map(str::to_owned).collect()
}

/// Like [`lines`], without a last line that has not been ended yet.
pub fn finished_lines(raw: &[u8]) -> Vec<String> {
    let end = raw.iter().rposition(|&byte| byte == b'\n').map_or(0, |index| index + 1);
    lines(&raw[..end])
}

pub fn first_failure(lines: &[String]) -> Option<&str> {
    first_failure_index(lines).map(|index| lines[index].as_str())
}

pub fn first_failure_index(lines: &[String]) -> Option<usize> {
    lines.iter().position(|line| FAILURE_PREFIXES.iter().any(|prefix| line.starts_with(prefix)))
}

/// Every warning must start with one of `expected`, and each of those must be there.
pub fn check_warnings(lines: &[String], expected: &[&str]) -> Result<(), String> {
    let warnings = || lines.iter().filter_map(|line| line.strip_prefix(WARNING_PREFIX));
    let is_expected = |warning: &str| expected.iter().any(|start| warning.starts_with(start));
    if let Some(warning) = warnings().find(|warning| !is_expected(warning)) {
        return Err(format!("the guest warned {warning:?}"));
    }
    match expected.iter().find(|start| !warnings().any(|warning| warning.starts_with(**start))) {
        Some(missing) => Err(format!("no warning starts with {missing:?}")),
        None => Ok(()),
    }
}

fn strip_escapes(text: &str) -> String {
    let mut stripped = String::with_capacity(text.len());
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        match character {
            ESCAPE => {
                // `ESC [` starts a sequence that runs to a byte in '@'..='~'. Others have one byte.
                if characters.next() == Some('[') {
                    characters.by_ref().find(|end| ('@'..='~').contains(end));
                }
            }
            '\n' => stripped.push('\n'),
            control if control.is_control() => {}
            other => stripped.push(other),
        }
    }
    stripped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firmware_escape_sequences_do_not_hide_a_line_start() {
        let raw = b"\x1b[2J\x1b[01;01H\x1b=[loader] start\r\n[info] boot complete\r\n";
        assert_eq!(lines(raw), ["[loader] start", "[info] boot complete"]);
    }

    #[test]
    fn an_unfinished_line_is_only_in_the_full_list() {
        let raw = b"[info] one\n[info] boot comp";
        assert_eq!(finished_lines(raw), ["[info] one"]);
        assert_eq!(lines(raw), ["[info] one", "[info] boot comp"]);
        assert!(finished_lines(b"[info]").is_empty());
    }

    #[test]
    fn failures_are_found_at_line_starts_only() {
        let log = lines(b"[info] no [error] here\n[panic] at main.rs:1\n[error] later\n");
        assert_eq!(first_failure(&log), Some("[panic] at main.rs:1"));
        assert_eq!(first_failure(&log[..1]), None);
        assert_eq!(first_failure(&log[2..]), Some("[error] later"));
    }

    #[test]
    fn a_loader_failure_counts_even_if_a_later_attempt_boots() {
        for failure in ["[loader] error: no display", "[loader] panic: at main.rs:1"] {
            let raw = format!("[loader] start\n{failure}\n[loader] start\n[info] boot complete\n");
            assert_eq!(first_failure(&lines(raw.as_bytes())), Some(failure));
        }
    }

    #[test]
    fn exactly_the_expected_warnings_pass() {
        let log = lines(b"[info] a\n[warning] ahci at 1: timed out\n[warning] ahci at 2: gone\n");
        assert_eq!(check_warnings(&log, &["ahci at 2", "ahci at 1"]), Ok(()));
        let unexpected = check_warnings(&log, &["ahci at 1"]).unwrap_err();
        assert_eq!(unexpected, "the guest warned \"ahci at 2: gone\"");
        let missing = check_warnings(&log[..1], &["nvme"]).unwrap_err();
        assert_eq!(missing, "no warning starts with \"nvme\"");
    }
}
