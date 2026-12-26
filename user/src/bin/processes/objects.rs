//! Programs that end while they hold windows, messages, shared memory, terminals and the display. The
//! kernel compares what is free before and after.

use crate::program::{NONE, command, expect_end, start};
use abi::limits::{CHANNEL_MESSAGES, SHARED_OBJECTS, TERMINALS};
use abi::{Error, ExitStatus, Readiness};
use core::time::Duration;
use user::channel::Channel;
use user::display::Display;
use user::files::File;
use user::poll::{entry, poll};
use user::process::{Group, Pipe, WaitLimit, terminate, wait};
use user::shared_memory::{MapAccess, SharedMemory};
use user::system;
use user::terminal::{TerminalWindow, read_secret};
use usertests::processes::ROUNDS_OF_OBJECTS;

/// What a holder does once it has everything.
const ENDS: [&str; 6] = ["poll", "secret", "window", "flood", "exit", "crash"];
const OBJECT_BYTES: u64 = 50_000;

pub fn run() {
    for round in 0..ROUNDS_OF_OBJECTS {
        for end in ENDS {
            end_a_holder(end, round as u64);
        }
        messages_without_a_reader_are_dropped();
    }
    everything_can_be_had_again();
}

fn end_a_holder(end: &str, round: u64) {
    let pipe = Pipe::new().expect("a pipe is free");
    let child = start(&["objects-hold", end], [NONE, pipe.writer.descriptor() as u32, NONE]);
    drop(pipe.writer);
    // On every second round the end comes anywhere in its preparation.
    if round.is_multiple_of(2) {
        assert_eq!(pipe.reader.read(&mut [0; 1]), Ok(1), "it has everything");
    }
    system::sleep(Duration::from_millis(round * 3));
    match end {
        "exit" => expect_end(child, ExitStatus::Exited(0)),
        "crash" => assert!(matches!(wait(child), Ok(ExitStatus::Killed { .. }))),
        _ => {
            let result = terminate(child);
            assert_eq!((result, wait(child)), (Ok(()), Ok(ExitStatus::Terminated)), "{end}");
        }
    }
}

/// The role of the programs that are ended.
pub fn hold(end: &str) -> Result<(), Error> {
    let (own, other) = Channel::pair()?;
    let object = SharedMemory::new(OBJECT_BYTES)?;
    let _mappings = [object.map(MapAccess::ReadWrite)?, object.map(MapAccess::ReadOnly)?];
    while own.send(b"never read", Some(&object)).is_ok() {}
    drop(object);
    let (window, side) = TerminalWindow::new(80, 25)?;
    window.send_keys(b"typed before anybody reads")?;
    let display = Display::open()?;
    File::from_descriptor(1).write_all(b"x")?;
    match end {
        "poll" => {
            let wanted = Readiness::READABLE;
            let mut entries =
                [entry(own.descriptor(), wanted), entry(display.descriptor(), wanted)];
            poll(&mut entries, WaitLimit::Forever).map(drop)
        }
        "secret" => {
            // The end of the window ends this one too, and nobody waits for it.
            let at_terminal = command(&["objects-ask"], [side.descriptor() as u32; 3]);
            wait(at_terminal.group(Group::New).own_terminal(true).start()?).map(drop)
        }
        "window" => {
            let mut shown = [0; 64];
            loop {
                window.read(&mut shown)?;
            }
        }
        "flood" => loop {
            side.write_all(&[b'x'; 500])?;
        },
        "crash" => {
            // SAFETY: the kernel has nothing there for the program, so this ends it.
            unsafe { core::ptr::without_provenance_mut::<u32>(16).write_volatile(1) };
            Ok(())
        }
        _ => {
            drop(other);
            Ok(())
        }
    }
}

pub fn ask() -> Result<(), Error> {
    read_secret(&File::from_descriptor(0), &mut [0; 64]).map(drop)
}

fn messages_without_a_reader_are_dropped() {
    let (own, other) = Channel::pair().expect("there are free channels");
    for _ in 0..CHANNEL_MESSAGES {
        let object = SharedMemory::new(1).expect("there is memory");
        own.send(b"x", Some(&object)).expect("there is room");
    }
    drop(own);
    drop(other);
}

fn everything_can_be_had_again() {
    drop(Display::open().expect("nobody has the screen"));
    let objects = [(); SHARED_OBJECTS / 4]
        .map(|()| SharedMemory::new(OBJECT_BYTES).expect("the places are free again"));
    drop(objects);
    let windows = [(); TERMINALS]
        .map(|()| TerminalWindow::new(80, 25).expect("all terminals are free again"));
    drop(windows);
}
