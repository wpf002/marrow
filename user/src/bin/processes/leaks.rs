//! Many starts and ends of every kind. The kernel compares what is free before and after.

use crate::program::{NONE, SUCCESS, command, expect_end, failed_with, start};
use abi::{Error, ExitStatus, OpenFlags};
use core::time::Duration;
use user::files::{File, remove};
use user::process::{Command, Group, Pipe, terminate};
use user::system;
use usertests::processes::FILE;

const ROUNDS: u64 = 25;
const NO_PROGRAM: &str = "/no-program";

pub fn run() {
    File::create(NO_PROGRAM).and_then(|file| file.write_all(b"text")).expect("there is room");
    for round in 0..ROUNDS {
        end_a_chain(round);
        break_a_pipe();
        expect_end(start(&["orphans", "6"], [NONE; 3]), SUCCESS);
        end_orphans();
        fail_to_start();
    }
    assert_eq!(remove(NO_PROGRAM), Ok(()));
}

/// Without `init`, nobody waits for these.
pub fn end_orphans() {
    for entry in user::process::list() {
        let entry = entry.expect("the entry can be read");
        if entry.parent == 0 && entry.id != system::process_id() {
            let result = terminate(entry.id);
            assert!(matches!(result, Ok(()) | Err(Error::NoSuchProcess)), "{result:?}");
        }
    }
}

/// Programs that wait for each other through pipes and files, ended at different moments.
fn end_a_chain(round: u64) {
    let file = File::open(FILE, OpenFlags::READ).expect("it is there");
    let pipe = Pipe::new().expect("a pipe is free");
    let [from, to] = [&pipe.reader, &pipe.writer].map(|end| end.descriptor() as u32);
    let descriptor = file.descriptor() as u32;
    let children = [
        start(&["flood"], [descriptor, to, to]),
        start(&["copy"], [from, to, descriptor]),
        start(&["wait"], [from, from, from]),
        start(&["disk"], [descriptor; 3]),
    ];
    drop((file, pipe));
    system::sleep(Duration::from_millis(round * 2));
    for child in children {
        terminate(child).expect("it is a child");
    }
    for child in children {
        expect_end(child, ExitStatus::Terminated);
    }
}

fn break_a_pipe() {
    let pipe = Pipe::new().expect("a pipe is free");
    let writer = start(&["flood"], [NONE, pipe.writer.descriptor() as u32, NONE]);
    drop(pipe);
    expect_end(writer, failed_with(Error::BrokenPipe));
}

/// Each of these fails at another step.
fn fail_to_start() {
    let pipe = Pipe::new().expect("a pipe is free");
    let ends = [&pipe.reader, &pipe.writer].map(|end| end.descriptor() as u32);
    let streams = [ends[0], ends[1], ends[1]];
    let plain = |path| Command::new(path, "actor").streams(streams);
    assert_eq!(plain("/missing").start(), Err(Error::NotFound));
    assert_eq!(plain("/bin").start(), Err(Error::IsDirectory));
    assert_eq!(plain(NO_PROGRAM).start(), Err(Error::BadExecutable));
    assert_eq!(plain(FILE).streams([ends[0], ends[1], 31]).start(), Err(Error::BadDescriptor));
    assert_eq!(plain(FILE).group(Group::Of(1 << 40)).start(), Err(Error::NotPermitted));
    assert_eq!(plain(FILE).in_foreground(true).start(), Err(Error::NotTerminal));
    // The kernel gives only one stream to a program that has all the children it can have.
    let children = [(); abi::limits::CHILDREN].map(|()| start(&["sleep"], [NONE; 3]));
    assert_eq!(command(&["sleep"], streams).start(), Err(Error::LimitReached));
    for child in children {
        terminate(child).expect("it is a child");
        expect_end(child, ExitStatus::Terminated);
    }
}
