//! The cases for descriptors, pipes, arguments, the terminal and the ends of processes.

use super::user::{check_no_kills, old_cpu_case, user_case};
use crate::evidence::Evidence;
use crate::harness::TestCase;

const CALLS_PASSED: &str = "[info] test passed: process-calls";
const DESKTOP_PASSED: &str = "[info] test passed: desktop-calls";
const NETWORK_CALLS_PASSED: &str = "[info] test passed: net-calls";

pub const ALL: &[TestCase] = &[
    user_case("process-start", "[info] test passed: process-start", check_no_kills),
    TestCase {
        counts_instructions: true,
        ..user_case("process-pipes", "[info] test passed: process-pipes", check_no_kills)
    },
    user_case("process-terminate", "[info] test passed: process-terminate", check_no_kills),
    user_case("process-leaks", "[info] test passed: process-leaks", check_no_kills),
    user_case("process-init", "[info] test passed: process-init", check_no_kills),
    user_case("process-calls", CALLS_PASSED, check_no_kills),
    old_cpu_case("process-calls-old-cpu", "process-calls", CALLS_PASSED, check_no_kills),
    user_case("desktop-calls", DESKTOP_PASSED, check_no_kills),
    old_cpu_case("desktop-calls-old-cpu", "desktop-calls", DESKTOP_PASSED, check_no_kills),
    user_case("process-terminal", "[info] test passed: process-terminal", check_no_kills),
    TestCase {
        counts_instructions: true,
        ..user_case("process-share", "[info] test passed: process-share", check_writers)
    },
    user_case("net-calls", NETWORK_CALLS_PASSED, check_no_kills),
    old_cpu_case("net-calls-old-cpu", "net-calls", NETWORK_CALLS_PASSED, check_no_kills),
    // The clock runs ahead while all wait, so a minute after the last connection is short.
    TestCase {
        counts_instructions: true,
        ..user_case("net-leaks", "[info] test passed: net-leaks", check_no_kills)
    },
    TestCase {
        counts_instructions: true,
        ..user_case("net-idle", "[info] test passed: net-idle", check_no_kills)
    },
];

/// The programs beside the measured one must have written all the time, or the measurement means
/// nothing.
fn check_writers(evidence: &Evidence) -> Result<(), String> {
    /// The terminal's buffer holds about a hundred.
    const LEAST_LINES: usize = 300;
    for (writer, part) in [("terminal", "abcdefghijklmnopqrstuvwxyz"), ("log", "xxxxxxxxxx")] {
        let count = evidence.serial.iter().filter(|line| line.contains(part)).count();
        if count < LEAST_LINES {
            return Err(format!("only {count} lines were written to the {writer}"));
        }
    }
    check_no_kills(evidence)
}
