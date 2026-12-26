//! `init` takes over processes whose parent has ended, and can always start something.

use crate::program::{NONE, SUCCESS, command, expect_end, failed_with, start};
use abi::limits::{CHILDREN, PROCESSES};
use abi::{Error, ExitStatus, FIRST_USER, RawProcessEntry};
use alloc::format;
use alloc::vec::Vec;
use core::time::Duration;
use user::process::{WaitLimit, is_running, list, terminate, wait_any};
use user::system;

const TIME_LIMIT: Duration = Duration::from_secs(60);

pub fn run() {
    orphans_are_adopted();
    nobody_ends_init();
    entries_are_kept_for_init();
}

fn processes() -> Vec<RawProcessEntry> {
    list().map(|entry| entry.expect("the entry can be read")).collect()
}

fn children() -> Vec<RawProcessEntry> {
    let own = system::process_id();
    processes().into_iter().filter(|entry| entry.parent == own).collect()
}

/// More than `init` could start itself.
fn orphans_are_adopted() {
    const PARENTS: usize = 3;
    const ORPHANS: usize = 14;
    const LEFT: usize = PARENTS * ORPHANS / 2;
    let end = system::clock() + TIME_LIMIT;
    let first = start(&["orphan-makers", &format!("{PARENTS}"), &format!("{ORPHANS}")], [NONE; 3]);
    // The parents have ended once only `init`, the first one of the session and the orphans are left.
    while processes().len() != LEFT + 2 || children().len() != LEFT + 1 {
        assert!(system::clock() < end, "{} processes are left", processes().len());
        if let Ok(Some((_, status))) = wait_any(WaitLimit::AtMost(Duration::from_millis(20))) {
            assert_eq!(status, SUCCESS);
        }
    }
    let is_right = |entry: &RawProcessEntry| is_running(entry) && entry.name() == Some("processes");
    assert!(children().iter().all(is_right));
    // They don't count as children that `init` has started.
    let own = [(); CHILDREN - 1].map(|()| start(&["sleep"], [NONE; 3]));
    assert_eq!(command(&["sleep"], [NONE; 3]).start(), Err(Error::LimitReached));
    for child in own {
        terminate(child).expect("init may end everything");
        expect_end(child, ExitStatus::Terminated);
    }
    end_session(first);
}

/// Ends the first process of the only session, and with it all others.
fn end_session(first: u64) {
    let end = system::clock() + TIME_LIMIT;
    terminate(first).expect("init may end everything");
    loop {
        assert!(system::clock() < end, "{} processes are left", processes().len());
        match wait_any(WaitLimit::AtMost(TIME_LIMIT)) {
            Ok(ended) => assert_eq!(ended.map(|(_, status)| status), Some(ExitStatus::Terminated)),
            Err(error) => break assert_eq!(error, Error::NoSuchChild),
        }
    }
    assert_eq!(processes().len(), 1);
}

fn nobody_ends_init() {
    let own = system::process_id();
    assert_eq!(terminate(own), Err(Error::NotPermitted));
    let child = start(&["terminate", &format!("{own}")], [NONE; 3]);
    expect_end(child, failed_with(Error::NotPermitted));
    // Nor does a user end a shell of the system, which each child of `init` is.
    let shell = start(&["sleep"], [NONE; 3]);
    let victim = format!("{shell}");
    let other = command(&["terminate", &victim], [NONE; 3]).user(FIRST_USER).start();
    expect_end(other.expect("init can choose the user"), failed_with(Error::NotPermitted));
    terminate(shell).expect("init may end everything");
    expect_end(shell, ExitStatus::Terminated);
}

fn entries_are_kept_for_init() {
    /// Mirrors what the kernel keeps.
    const RESERVED: usize = 8;
    let count = || processes().len();
    // Not a child of `init`, since that could use the reserve too.
    let bomb = start(&["bomb-below"], [NONE; 3]);
    let mut most = 0;
    for _ in 0..50 {
        most = most.max(count());
        system::sleep(Duration::from_millis(20));
    }
    assert!(most >= PROCESSES - RESERVED, "the table never had more than {most} entries");
    for _ in 0..5 {
        expect_end(start(&["exit", "0"], [NONE; 3]), SUCCESS);
    }
    assert!(count() >= PROCESSES - RESERVED, "the bomb still fills the table");
    end_session(bomb);
}
