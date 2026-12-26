//! Pipes carry data whole and in order, and tell both sides when the other one has gone.

use crate::program::{NONE, SUCCESS, expect_end, failed_with, start};
use crate::share::cpu_share;
use abi::limits::{OPEN_FILES, PIPE_BYTES};
use abi::{Error, ExitStatus, FileKind};
use alloc::vec;
use alloc::vec::Vec;
use core::iter;
use core::time::Duration;
use user::process::{Pipe, terminate};
use user::system;
use usertests::processes::{PIPES, RESERVED_PIPES};

fn new_pipe() -> Pipe {
    Pipe::new().expect("a pipe is free")
}

pub fn run() {
    a_chain_keeps_the_data();
    ends_are_told_apart();
    a_reader_sees_the_end();
    a_writer_sees_that_nobody_reads();
    waiting_takes_no_time();
    pipes_have_a_limit();
}

fn a_chain_keeps_the_data() {
    const BYTES: &str = "1000003";
    const COPIERS: usize = 3;
    let first = new_pipe();
    let mut children =
        vec![start(&["produce", BYTES], [NONE, first.writer.descriptor() as u32, NONE])];
    let mut input = first.reader;
    drop(first.writer);
    for _ in 0..COPIERS {
        let next = new_pipe();
        let streams = [input.descriptor() as u32, next.writer.descriptor() as u32, NONE];
        children.push(start(&["copy"], streams));
        input = next.reader;
    }
    children.push(start(&["consume", BYTES], [input.descriptor() as u32, NONE, NONE]));
    drop(input);
    for child in children {
        expect_end(child, SUCCESS);
    }
}

fn ends_are_told_apart() {
    let pipe = new_pipe();
    assert_eq!(pipe.reader.write(b"x"), Err(Error::BadDescriptor));
    assert_eq!(pipe.writer.read(&mut [0]), Err(Error::BadDescriptor));
    assert_eq!(pipe.reader.seek(user::files::Position::Start(0)), Err(Error::NotSeekable));
    assert_eq!(pipe.writer.status().map(|status| status.kind), Ok(FileKind::Pipe));
    // Neither waits for anything.
    assert_eq!(pipe.reader.read(&mut []), Ok(0));
    assert_eq!(pipe.writer.write(b""), Ok(0));
}

fn a_reader_sees_the_end() {
    let pipe = new_pipe();
    pipe.writer.write_all(b"last words").expect("there is room");
    drop(pipe.writer);
    let mut text = [0; 4];
    for expected in [&b"last"[..], b" wor", b"ds", b"", b""] {
        let count = pipe.reader.read(&mut text).expect("the pipe can be read");
        assert_eq!(&text[..count], expected);
    }
    // The end also comes while a reader waits, and however the writer ends.
    let pipe = new_pipe();
    let reader = start(&["copy"], [pipe.reader.descriptor() as u32, NONE, NONE]);
    let writer = start(&["sleep"], [pipe.writer.descriptor() as u32; 3]);
    drop(pipe);
    system::sleep(Duration::from_millis(50));
    terminate(writer).expect("it is a child");
    expect_end(writer, ExitStatus::Terminated);
    expect_end(reader, SUCCESS);
}

fn a_writer_sees_that_nobody_reads() {
    let pipe = new_pipe();
    drop(pipe.reader);
    assert_eq!(pipe.writer.write(b"x"), Err(Error::BrokenPipe));
    // While it waits for room.
    let pipe = new_pipe();
    let writer = start(&["flood"], [NONE, pipe.writer.descriptor() as u32, NONE]);
    drop(pipe.writer);
    system::sleep(Duration::from_millis(50));
    drop(pipe.reader);
    expect_end(writer, failed_with(Error::BrokenPipe));
}

/// A program that waits at a full pipe, and one that waits at an empty one, leave the CPU to others.
fn waiting_takes_no_time() {
    let [full, empty] = [new_pipe(), new_pipe()];
    let writer = start(&["flood"], [NONE, full.writer.descriptor() as u32, NONE]);
    let reader = start(&["copy"], [empty.reader.descriptor() as u32, NONE, NONE]);
    system::sleep(Duration::from_millis(100));
    let least = (0..5).map(|_| cpu_share(Duration::from_millis(400)).percent).min();
    assert!(least >= Some(90), "beside waiting programs only {least:?} % of the CPU are left");
    // The writer has filled the pipe to the last byte, and goes on once there is room.
    let mut data = vec![0; PIPE_BYTES];
    assert_eq!(full.reader.read(&mut data), Ok(PIPE_BYTES));
    assert!(!data.contains(&0), "less than a full pipe was there");
    assert_eq!(full.reader.read_all(&mut data), Ok(PIPE_BYTES));
    drop((full, empty));
    expect_end(writer, failed_with(Error::BrokenPipe));
    expect_end(reader, SUCCESS);
}

/// The children want all of them. They get all but those that are kept back for this program, which is
/// the first one of its session.
fn pipes_have_a_limit() {
    const PIPES_OF_CHILD: usize = OPEN_FILES / 2;
    const TIME_LIMIT: Duration = Duration::from_secs(20);
    let children = [(); PIPES / PIPES_OF_CHILD]
        .map(|()| start(&["hold-pipes", &alloc::format!("{PIPES_OF_CHILD}")], [NONE; 3]));
    let end = system::clock() + TIME_LIMIT;
    loop {
        let own: Vec<_> = iter::from_fn(|| Pipe::new().ok()).collect();
        assert!(own.len() >= RESERVED_PIPES, "only {} pipes are left", own.len());
        if own.len() == RESERVED_PIPES {
            assert_eq!(Pipe::new().map(drop), Err(Error::LimitReached));
            break;
        }
        drop(own);
        assert!(system::clock() < end, "there is no limit");
        system::sleep(Duration::from_millis(20));
    }
    for child in children {
        terminate(child).expect("it is a child");
        expect_end(child, ExitStatus::Terminated);
        let own: Vec<_> = (0..PIPES_OF_CHILD).map(|_| new_pipe()).collect();
        // Here the limit is that of the descriptors.
        assert_eq!(Pipe::new().map(drop), Err(Error::LimitReached));
        drop(own);
    }
}

/// The kernel has left hardly any memory.
pub fn run_without_memory() {
    assert_eq!(Pipe::new().map(drop), Err(Error::OutOfMemory));
}
