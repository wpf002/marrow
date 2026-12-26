//! `init` takes over processes whose parent has ended, and can always start something.

use crate::program::{NONE, SUCCESS, command, expect_end, failed_with, start};
use abi::limits::{CHILDREN, PROCESSES};
use abi::{Error, ExitStatus, RawProcessEntry};
use alloc::format;
use alloc::vec::Vec;
use core::time::Duration;
use user::process::{WaitLimit, is_running, list, terminate, wait_any};
use user::system;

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
    let parents = [(); PARENTS].map(|()| start(&["orphans", &format!("{ORPHANS}")], [NONE; 3]));
    let mut left = PARENTS * (1 + ORPHANS / 2);
    while left > PARENTS * ORPHANS / 2 {
        // Children of the parents that ended before them have gone with them, but one can also end
        // after its parent, and is waited for here then.
        let (child, status) = wait_any(WaitLimit::Forever)
            .expect("there are children")
            .expect("there is no time limit");
        assert_eq!(status, SUCCESS);
        left -= usize::from(parents.contains(&child));
    }
    while let Ok(Some((_, status))) = wait_any(WaitLimit::AtMost(Duration::from_millis(100))) {
        assert_eq!(status, SUCCESS);
    }
    let adopted = children();
    assert_eq!(adopted.len(), left);
    assert_eq!(processes().len(), left + 1);
    assert!(adopted.iter().all(|entry| is_running(entry) && entry.name() == Some("processes")));
    // They don't count as children that `init` has started.
    let own = [(); CHILDREN].map(|()| start(&["sleep"], [NONE; 3]));
    assert_eq!(command(&["sleep"], [NONE; 3]).start(), Err(Error::LimitReached));
    for child in own {
        terminate(child).expect("init may end everything");
        expect_end(child, ExitStatus::Terminated);
    }
    end_all();
}

/// Ends all other processes and waits for them.
fn end_all() {
    const TIME_LIMIT: Duration = Duration::from_secs(60);
    let end = system::clock() + TIME_LIMIT;
    let own = system::process_id();
    while processes().len() > 1 {
        assert!(system::clock() < end, "{} processes are left", processes().len());
        for entry in processes().iter().filter(|entry| entry.id != own && is_running(entry)) {
            assert!(matches!(terminate(entry.id), Ok(()) | Err(Error::NoSuchProcess)));
        }
        while let Ok(Some(_)) = wait_any(WaitLimit::AtMost(Duration::ZERO)) {}
    }
    assert_eq!(wait_any(WaitLimit::Forever), Err(Error::NoSuchChild));
}

fn nobody_ends_init() {
    let own = system::process_id();
    assert_eq!(terminate(own), Err(Error::NotPermitted));
    let child = start(&["terminate", &format!("{own}")], [NONE; 3]);
    expect_end(child, failed_with(Error::NotPermitted));
    // Nor a shell, which each child of `init` is.
    let shell = start(&["sleep"], [NONE; 3]);
    let other = start(&["terminate", &format!("{shell}")], [NONE; 3]);
    expect_end(other, failed_with(Error::NotPermitted));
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
    terminate(bomb).expect("init may end everything");
    for _ in 0..5 {
        expect_end(start(&["exit", "0"], [NONE; 3]), SUCCESS);
        while let Ok(Some(_)) = wait_any(WaitLimit::AtMost(Duration::ZERO)) {}
    }
    assert!(count() >= PROCESSES - RESERVED, "the rest of the bomb still fills the table");
    end_all();
}
