//! Programs get their arguments and exactly the descriptors they were given.

use crate::program::{NONE, SUCCESS, command, expect_end, failed_with, start};
use abi::limits::{ARGUMENT_BYTES, CHILDREN};
use abi::{Error, ExitStatus, OpenFlags, RawStartRequest, SAME_USER};
use alloc::string::String;
use alloc::vec;
use core::time::Duration;
use user::files::{File, Position, remove};
use user::process::{Command, Pipe, WaitLimit, wait, wait_any};
use user::{arguments, system};
use usertests::processes::FILE;

pub fn run() {
    arguments_arrive();
    blocks_have_a_limit();
    descriptors_are_inherited();
    positions_are_shared();
    an_inherited_file_is_open();
    children_are_waited_for_in_any_order();
    children_have_a_limit();
}

fn arguments_arrive() {
    let long = String::from_utf8(vec![b'z'; 9000]).expect("it is ASCII");
    for role in [&["echo-block"][..], &["echo-block", "", "two words", "\u{e9}", "", &long]] {
        let pipe = Pipe::new().expect("a pipe is free");
        let child = start(role, [NONE, pipe.writer.descriptor() as u32, NONE]);
        drop(pipe.writer);
        let expected = arguments::encode("/", "actor", role.iter().copied()).expect("they fit");
        let mut block = vec![0; ARGUMENT_BYTES];
        let count = pipe.reader.read_all(&mut block).expect("the pipe can be read");
        assert!(block[..count] == expected[..], "{count} bytes of {}", expected.len());
        expect_end(child, SUCCESS);
    }
}

/// Starts this program with a block of the same byte, which the child checks and counts.
fn start_with_block(byte_length: usize) -> Result<u64, Error> {
    let block = vec![b'q'; byte_length];
    let request = RawStartRequest {
        path: FILE.as_ptr() as u64,
        path_length: FILE.len() as u64,
        arguments: block.as_ptr() as u64,
        arguments_length: byte_length as u64,
        descriptors: [NONE; 3],
        flags: 0,
        group: RawStartRequest::SAME_GROUP,
        session: RawStartRequest::SAME_SESSION,
        user: SAME_USER,
        reserved: 0,
    };
    // SAFETY: the path and the block are readable until the call returns.
    unsafe { system::start(&request) }
}

fn blocks_have_a_limit() {
    for byte_length in [1, 4095, 4096, 4097, ARGUMENT_BYTES] {
        let child = start_with_block(byte_length).expect("the block is allowed");
        expect_end(child, ExitStatus::Exited(byte_length as i32));
    }
    assert_eq!(start_with_block(ARGUMENT_BYTES + 1), Err(Error::TooLong));
    assert_eq!(start_with_block(0), Err(Error::InvalidArgument));
}

fn descriptors_are_inherited() {
    // Without any, nothing is open.
    expect_end(start(&["read"], [NONE; 3]), failed_with(Error::BadDescriptor));
    let input = Pipe::new().expect("a pipe is free");
    let output = Pipe::new().expect("a pipe is free");
    let [from, to] = [input.reader.descriptor(), output.writer.descriptor()].map(|end| end as u32);
    // The same one can be given three times, and the child has nothing else of its parent.
    let writer = start(&["produce", "3"], [to; 3]);
    let copier = start(&["copy"], [from, to, NONE]);
    drop((input.reader, output.writer));
    input.writer.write_all(b"hello").expect("the copier reads");
    drop(input.writer);
    expect_end(writer, SUCCESS);
    // If the copier had inherited the other end of its input, it would wait for itself.
    expect_end(copier, SUCCESS);
    let mut text = [0; 100];
    let count = output.reader.read_all(&mut text).expect("the pipe can be read");
    assert_eq!(count, 8, "{:?}", &text[..count]);
    assert!(text[..count].windows(5).any(|part| part == b"hello"));
}

const SHARED_FILE: &str = "/shared";

fn positions_are_shared() {
    let flags = OpenFlags::READ | OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE;
    let file = File::open(SHARED_FILE, flags).expect("the file can be made");
    file.write_all(b"0123456789abcdefghijABCDEFGHIJ").expect("there is room");
    file.seek(Position::Start(0)).expect("the position is valid");
    let descriptor = file.descriptor() as u32;
    let pipe = Pipe::new().expect("a pipe is free");
    let streams = [descriptor, pipe.writer.descriptor() as u32, NONE];
    for expected in [b"0123456789", b"abcdefghij"] {
        expect_end(start(&["position"], streams), SUCCESS);
        let mut text = [0; 10];
        pipe.reader.read_all(&mut text).expect("the pipe can be read");
        assert_eq!(&text, expected);
    }
    // The child moves the position of its parent, and the descriptor of the parent stays open.
    assert_eq!(file.seek(Position::Current(0)), Ok(20));
}

fn an_inherited_file_is_open() {
    let file = File::open_to_read(SHARED_FILE).expect("it is there");
    let pipe = Pipe::new().expect("a pipe is free");
    let child = start(&["copy"], [pipe.reader.descriptor() as u32, NONE, file.descriptor() as u32]);
    drop(file);
    assert_eq!(remove(SHARED_FILE), Err(Error::Busy), "only the child has it open");
    drop(pipe);
    expect_end(child, SUCCESS);
    assert_eq!(remove(SHARED_FILE), Ok(()));
    let missing = Command::new("/missing", "actor").streams([NONE; 3]).start();
    assert_eq!(missing, Err(Error::NotFound));
}

fn children_are_waited_for_in_any_order() {
    assert_eq!(wait_any(WaitLimit::Forever), Err(Error::NoSuchChild));
    let sleeper = start(&["sleep"], [NONE; 3]);
    let before = system::clock();
    assert_eq!(wait_any(WaitLimit::AtMost(Duration::ZERO)), Ok(None));
    assert_eq!(wait_any(WaitLimit::AtMost(Duration::from_millis(50))), Ok(None));
    assert!(system::clock() - before >= Duration::from_millis(50));
    let mut children = [1, 2, 3].map(|code: i32| {
        let child = start(&["exit", &alloc::format!("{code}")], [NONE; 3]);
        (child, ExitStatus::Exited(code))
    });
    let mut ended = [(); 3].map(|()| {
        let ended = wait_any(WaitLimit::Forever).expect("there are children");
        ended.expect("there is no time limit")
    });
    children.sort_by_key(|child| child.0);
    ended.sort_by_key(|child| child.0);
    assert_eq!(ended, children);
    assert_eq!(wait(ended[0].0), Err(Error::NoSuchChild));
    system::terminate(sleeper).expect("it is a child");
    assert_eq!(wait_any(WaitLimit::Forever), Ok(Some((sleeper, ExitStatus::Terminated))));
}

fn children_have_a_limit() {
    let children: [u64; CHILDREN] = core::array::from_fn(|_| start(&["sleep"], [NONE; 3]));
    assert_eq!(command(&["sleep"], [NONE; 3]).start(), Err(Error::LimitReached));
    for child in children {
        system::terminate(child).expect("it is a child");
        expect_end(child, ExitStatus::Terminated);
    }
}
