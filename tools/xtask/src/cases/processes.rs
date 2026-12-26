//! The cases for descriptors, pipes, arguments, the terminal and the ends of processes.

use super::user::{check_no_kills, old_cpu_case, user_case};
use crate::evidence::Evidence;
use crate::harness::TestCase;

const CALLS_PASSED: &str = "[info] test passed: process-calls";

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
    user_case("process-terminal", "[info] test passed: process-terminal", check_no_kills),
    TestCase {
        counts_instructions: true,
        ..user_case("process-share", "[info] test passed: process-share", check_writers)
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
