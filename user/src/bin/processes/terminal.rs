//! What a program sees of the terminal. The kernel presses the keys, some of them again and again.

use crate::program::{NONE, SUCCESS, command, expect_end, failed_with, start};
use crate::stream::Stream;
use abi::layout::STACK_BOTTOM;
use abi::{Call, Error, ExitStatus, FileKind, Origin, RawFileStatus};
use alloc::vec::Vec;
use core::time::Duration;
use user::process::{Group, terminate};
use user::system::{self, call, read_line};
use usertests::processes::{LAST_LINE, long_output};

const TERMINAL: Stream = Stream(0);

/// Reads what [`usertests::processes::TYPED`] types.
pub fn read_lines() {
    let mut line = [0; 100];
    let mut read = |uses_history: bool, limit: usize| {
        let buffer = &mut line[..limit];
        let count = if uses_history { read_line(0, buffer) } else { TERMINAL.read(buffer) };
        let count = count.expect("this program has the foreground");
        alloc::string::String::from_utf8(line[..count].to_vec()).expect("it is ASCII")
    };
    assert_eq!(read(false, 100), "hello\n");
    assert_eq!(read(true, 100), "first\n");
    assert_eq!(read(true, 100), "second\n");
    assert_eq!(read(true, 100), "first\n", "two lines up");
    assert_eq!(read(false, 100), "", "the end of the input");
    assert_eq!(read(false, 0), "");
    for expected in ["abc", "def", "g\n"] {
        assert_eq!(read(false, 3), expected);
    }
    let kept = [100, u64::MAX, STACK_BOTTOM - 1];
    for address in kept {
        // SAFETY: the kernel must refuse to write there.
        let result = unsafe { call(Call::Read, [0, address, 10]) };
        assert_eq!(result, Err(Error::BadAddress));
    }
    assert_eq!(read(true, 100), "kept\n");
    assert_eq!(read(false, 100), "\n", "without the history, Up does nothing");
    let mut status = RawFileStatus::default();
    // SAFETY: the kernel writes only to `status`, which is borrowed for this alone.
    let results = unsafe {
        [
            call(Call::StatusOfOpen, [0, &raw mut status as u64, 0]),
            call(Call::Seek, [0, 0, Origin::Start as u64]),
        ]
    };
    assert_eq!(results, [Ok(0), Err(Error::NotSeekable)]);
    assert_eq!(status.kind, FileKind::Terminal as u64);
    TERMINAL.write_all(b"end\n").expect("anyone can write");
}

/// Ctrl+C can come before this program reads. Then the kernel presses it again.
pub fn read_until_interrupted() {
    for uses_history in [false, true] {
        let mut line = [0; 100];
        let result = if uses_history { read_line(0, &mut line) } else { TERMINAL.read(&mut line) };
        assert_eq!(result, Err(Error::Interrupted));
    }
}

/// Each child in the foreground is ended by Ctrl+C, and then this program can read again.
pub fn hand_over() {
    const ALL_STREAMS: [u32; 3] = [0, 1, 2];
    for role in ["sleep", "spin", "copy", "flood", "wait", "wait-any"] {
        let bystander = start(&["sleep"], [NONE; 3]);
        let role = [role];
        let command = command(&role, ALL_STREAMS).group(Group::New).in_foreground(true);
        let child = command.start().expect("this program has the foreground");
        expect_end(child, ExitStatus::Interrupted);
        assert_eq!(terminate(bystander), Ok(()), "it is in another group");
        expect_end(bystander, ExitStatus::Terminated);
    }
    let mut line = [0; 100];
    loop {
        match TERMINAL.read(&mut line) {
            Ok(count) => {
                assert_eq!(line[..count].strip_suffix(b"\n"), Some(LAST_LINE.as_bytes()));
                return;
            }
            // Pressed for the last child, but too late.
            Err(error) => assert_eq!(error, Error::Interrupted),
        }
    }
}

/// More than the terminal keeps, so the writer has to wait until the kernel has shown some.
pub fn write_much() {
    let text: Vec<u8> = long_output().collect();
    Stream(1).write_all(&text).expect("the terminal takes text");
}

/// Programs in other groups can write, but neither read nor take the foreground.
pub fn stay_in_background() {
    let background =
        |role: &[&str]| command(role, [0, 1, 2]).group(Group::New).start().expect("it can start");
    expect_end(background(&["read"]), failed_with(Error::NotPermitted));
    expect_end(background(&["take-foreground"]), failed_with(Error::NotPermitted));
    expect_end(background(&["echo-block"]), SUCCESS);
    // One that loses the foreground while it reads is refused as well.
    let reader = start(&["read"], [0, 1, 2]);
    system::sleep(Duration::from_millis(50));
    let front = command(&["sleep"], [0, 1, 2]).group(Group::New).in_foreground(true);
    let front = front.start().expect("this program has the foreground");
    expect_end(reader, failed_with(Error::NotPermitted));
    terminate(front).expect("it is a child");
    expect_end(front, ExitStatus::Terminated);
    // It came back without Ctrl+C.
    let front = command(&["exit", "0"], [0, 1, 2]).group(Group::New).in_foreground(true).start();
    expect_end(front.expect("this program has the foreground again"), SUCCESS);
}
