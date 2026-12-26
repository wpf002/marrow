//! The cases for descriptors, pipes, arguments, the terminal and the ends of processes.

use super::user::{check_no_kills, old_cpu_case, user_case};
use crate::harness::TestCase;

const CALLS_PASSED: &str = "[info] test passed: process-calls";

pub const ALL: &[TestCase] = &[
    user_case("process-start", "[info] test passed: process-start", check_no_kills),
    user_case("process-pipes", "[info] test passed: process-pipes", check_no_kills),
    user_case("process-terminate", "[info] test passed: process-terminate", check_no_kills),
    user_case("process-leaks", "[info] test passed: process-leaks", check_no_kills),
    user_case("process-init", "[info] test passed: process-init", check_no_kills),
    user_case("process-calls", CALLS_PASSED, check_no_kills),
    old_cpu_case("process-calls-old-cpu", "process-calls", CALLS_PASSED, check_no_kills),
    user_case("process-terminal", "[info] test passed: process-terminal", check_no_kills),
    TestCase {
        is_timed: true,
        ..user_case("process-share", "[info] test passed: process-share", check_no_kills)
    },
];
