//! `Terminate` ends a process in every state, and only processes that the caller may end.

use crate::leaks::end_orphans;
use crate::program::{NONE, SUCCESS, command, expect_end, failed_with, start};
use abi::{Error, ExitStatus};
use alloc::format;
use alloc::vec::Vec;
use core::time::Duration;
use user::process::{Pipe, terminate, wait};
use user::system;
use usertests::processes::scenario;

/// Enough for a child to reach what it waits for.
const TIME_TO_START: Duration = Duration::from_millis(60);
/// Longer than any end should take, even with others on the CPU, and shorter than any wait here.
const TIME_TO_END: Duration = Duration::from_secs(5);

fn end_and_check(child: u64) {
    let before = system::clock();
    terminate(child).expect("it is of the same session");
    expect_end(child, ExitStatus::Terminated);
    assert!(system::clock() - before < TIME_TO_END, "the end of {child} took too long");
    assert_eq!(terminate(child), Err(Error::NoSuchProcess));
}

pub fn run() {
    states_can_be_ended();
    the_disk_works_afterwards();
    an_early_end_is_seen();
    the_first_end_counts();
    only_programs_of_the_same_user_can_be_ended();
    ids_are_never_used_again();
    // What the ended ones were waiting for.
    end_orphans();
}

fn states_can_be_ended() {
    #[derive(Clone, Copy)]
    enum Streams {
        None,
        EmptyPipe,
        Pipe,
        Terminal,
    }
    let roles: [(&[&str], Streams); 9] = [
        (&["sleep"], Streams::None),
        (&["spin"], Streams::None),
        (&["wait"], Streams::None),
        (&["wait-any"], Streams::None),
        (&["copy"], Streams::EmptyPipe),
        (&["flood"], Streams::Pipe),
        (&["disk"], Streams::None),
        (&["read"], Streams::Terminal),
        // The kernel shows nothing meanwhile, so this fills the terminal's buffer.
        (&["flood"], Streams::Terminal),
    ];
    for (role, streams) in roles {
        // The later times end it while it starts or just after.
        for delay in [TIME_TO_START, Duration::from_millis(15), Duration::ZERO] {
            let pipe = Pipe::new().expect("a pipe is free");
            let descriptors = match streams {
                Streams::None => [NONE; 3],
                Streams::EmptyPipe => [pipe.reader.descriptor() as u32, NONE, NONE],
                Streams::Pipe => [NONE, pipe.writer.descriptor() as u32, NONE],
                Streams::Terminal => [0, 1, 2],
            };
            let child = start(role, descriptors);
            if !delay.is_zero() {
                system::sleep(delay);
            }
            end_and_check(child);
        }
    }
}

/// A program that was ended in the middle of a change must not leave the filesystem locked.
fn the_disk_works_afterwards() {
    for delay in [3, 7, 20, 45] {
        let children = [(); 3].map(|()| start(&["disk"], [NONE; 3]));
        system::sleep(Duration::from_millis(delay));
        children.into_iter().for_each(end_and_check);
    }
    user::files::sync().expect("the disk works");
}

/// Of a process that ends while another one already waits for it.
fn an_early_end_is_seen() {
    let sleeper = start(&["sleep"], [NONE; 3]);
    let killer = start(&["terminate", &format!("{sleeper}")], [NONE; 3]);
    expect_end(sleeper, ExitStatus::Terminated);
    expect_end(killer, SUCCESS);
}

/// A process that has ended on its own keeps that status.
fn the_first_end_counts() {
    let child = start(&["exit", "9"], [NONE; 3]);
    system::sleep(TIME_TO_START);
    assert_eq!(terminate(child), Err(Error::NoSuchProcess));
    expect_end(child, ExitStatus::Exited(9));
    expect_end(start(&["terminate-self"], [NONE; 3]), ExitStatus::Terminated);
    for _ in 0..200 {
        let child = start(&["exit", "9"], [NONE; 3]);
        for _ in 0..child % 5 {
            system::yield_now();
        }
        let expected = match terminate(child) {
            // It may have been on its way out.
            Ok(()) => &[ExitStatus::Terminated, ExitStatus::Exited(9)][..],
            Err(Error::NoSuchProcess) => &[ExitStatus::Exited(9)],
            Err(error) => panic!("{error:?}"),
        };
        let status = wait(child).expect("it is a child");
        assert!(expected.contains(&status), "{status:?}, not {expected:?}");
    }
}

fn only_programs_of_the_same_user_can_be_ended() {
    const USER: u32 = 1000;
    let own = format!("{}", system::process_id());
    let as_user = |role: &[&str], user| {
        let child = command(role, [NONE; 3]).user(user).start();
        child.expect("the system can choose the user")
    };
    expect_end(as_user(&["terminate", &own], USER), failed_with(Error::NotPermitted));
    let victim = as_user(&["sleep"], USER);
    let victim_number = format!("{victim}");
    let end_victim = ["terminate", &victim_number];
    expect_end(as_user(&end_victim, USER + 1), failed_with(Error::NotPermitted));
    expect_end(as_user(&end_victim, USER), SUCCESS);
    expect_end(victim, ExitStatus::Terminated);
    for absent in ["0", "999999999", "18446744073709551615"] {
        let child = start(&["terminate", absent], [NONE; 3]);
        expect_end(child, failed_with(Error::NoSuchProcess));
    }
}

fn ids_are_never_used_again() {
    let mut ids: Vec<u64> = Vec::new();
    for _ in 0..100 {
        let child = start(&["sleep"], [NONE; 3]);
        assert!(ids.iter().all(|&id| id < child));
        ids.push(child);
        end_and_check(child);
        assert_eq!(terminate(ids[ids.len() / 2]), Err(Error::NoSuchProcess));
    }
}

/// The argument names a process that the kernel has started.
pub fn end_stranger(argument: u64) {
    let stranger = argument & !scenario::TERMINATE_STRANGER;
    assert_eq!(terminate(stranger), Err(Error::NotPermitted));
}

/// Starts programs that start each other for ever, and waits until all of them are gone. The kernel
/// presses Ctrl+\.
pub fn survive_bomb() {
    let bomb = start(&["bomb"], [NONE; 3]);
    expect_end(bomb, ExitStatus::Interrupted);
}
