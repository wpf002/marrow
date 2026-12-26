//! Channels, shared memory, waiting for several things, terminals of windows, the display, users and
//! random numbers.

use crate::program::{NONE, SUCCESS, command, expect_end, failed_with, start};
use abi::limits::{
    CHANNEL_MESSAGES, CHANNELS, INPUT_EVENTS, MESSAGE_BYTES, POLL_ENTRIES, RANDOM_BYTES,
    SHARED_BYTES, SHARED_OBJECTS, TERMINALS,
};
use abi::{
    Call, Error, ExitStatus, Mode, OpenFlags, RawInputEvent, RawPollEntry, RawRectangle, Readiness,
    SYSTEM_USER,
};
use alloc::string::String;
use alloc::vec::Vec;
use alloc::{format, vec};
use core::time::Duration;
use user::channel::Channel;
use user::display::Display;
use user::files::{File, set_access, status};
use user::poll::{entry, poll};
use user::process::{Command, Group, Pipe, Session, WaitLimit, terminate, wait};
use user::shared_memory::{MapAccess, SharedMemory};
use user::system::{self, call, random, user_id};
use user::terminal::{TerminalWindow, read_secret};

const USER: u32 = 1000;
const PAGE: u64 = abi::layout::PAGE_SIZE;
/// Enough for a child to reach what it waits for.
const TIME_TO_START: Duration = Duration::from_millis(60);
/// Longer than anything here takes.
const PATIENCE: WaitLimit = WaitLimit::AtMost(Duration::from_secs(10));
const SHORT: WaitLimit = WaitLimit::AtMost(Duration::from_millis(30));

pub fn run() {
    messages_carry_memory();
    a_receiver_without_room_loses_nothing();
    shared_memory_has_limits();
    mappings_keep_their_access();
    a_poll_waits_for_all_kinds();
    a_poll_checks_everything_first();
    a_window_is_the_terminal_of_its_programs();
    nobody_sees_a_secret();
    the_end_of_a_window_ends_its_programs();
    only_one_program_has_the_display();
    users_are_kept_apart();
    random_numbers_differ();
    tables_can_be_filled();
}

/// The roles of the programs that the scenario starts.
pub fn play(role: &str) -> Result<(), Error> {
    match role {
        "desktop-peer" => answer_messages(),
        "desktop-secret" => tell_secret(),
        "desktop-user" => {
            check_user();
            Ok(())
        }
        role => panic!("unknown role {role}"),
    }
}

fn pair() -> (Channel, Channel) {
    Channel::pair().expect("there are free channels")
}

fn memory(byte_length: u64) -> SharedMemory {
    SharedMemory::new(byte_length).expect("there is enough memory")
}

/// Adds one to each word of the memory it gets, and answers with the message backwards.
fn answer_messages() -> Result<(), Error> {
    let channel = Channel::from_descriptor(0);
    loop {
        poll(&mut [entry(0, Readiness::READABLE)], WaitLimit::Forever)?;
        let message = match channel.receive() {
            Err(Error::BrokenPipe) => return Ok(()),
            message => message?,
        };
        if let Some(object) = &message.attached {
            let mapping = object.map(MapAccess::ReadWrite)?;
            for index in 0..mapping.byte_length() / size_of::<u32>() {
                mapping.write(index, mapping.read(index) + 1);
            }
        }
        let answer: Vec<u8> = message.bytes().iter().rev().copied().collect();
        channel.send(&answer, message.attached.as_ref())?;
    }
}

fn receive_within(channel: &Channel, limit: WaitLimit) -> user::channel::Message {
    let ready = poll(&mut [entry(channel.descriptor(), Readiness::READABLE)], limit);
    assert_eq!(ready, Ok(1), "a message should have come");
    channel.receive().expect("the poll said so")
}

fn messages_carry_memory() {
    const WORDS: usize = 3000;
    let (own, other) = pair();
    let peer = start(&["desktop-peer"], [other.descriptor(), NONE, NONE]);
    drop(other);
    let object = memory((WORDS * 4) as u64);
    assert_eq!(object.size(), Ok((WORDS as u64 * 4).next_multiple_of(PAGE)));
    let mapping = object.map(MapAccess::ReadWrite).expect("it can be mapped");
    assert!((0..WORDS).all(|index| mapping.read(index) == 0), "the memory is cleared");
    for round in 1..=3 {
        (0..WORDS).for_each(|index| mapping.write(index, index as u32 * round));
        own.send(b"abc", Some(&object)).expect("the peer listens");
        let answer = receive_within(&own, PATIENCE);
        assert_eq!(answer.bytes(), b"cba");
        assert!((0..WORDS).all(|index| mapping.read(index) == index as u32 * round + 1));
        let same = answer.attached.expect("it came back").map(MapAccess::ReadOnly);
        assert_eq!(same.expect("it can be mapped twice").read(WORDS - 1), mapping.read(WORDS - 1));
    }
    drop(own);
    expect_end(peer, SUCCESS);
}

fn a_receiver_without_room_loses_nothing() {
    let (first, second) = pair();
    assert_eq!(second.receive().err(), Some(Error::WouldBlock));
    assert_eq!(first.send(b"", None), Err(Error::InvalidArgument));
    assert_eq!(first.send(&[0; MESSAGE_BYTES + 1], None), Err(Error::TooLong));
    let bad = [first.descriptor().into(), b"x".as_ptr() as u64, 1, second.descriptor().into()];
    // SAFETY: the kernel only reads the message.
    let result = unsafe { call(Call::Send, bad) };
    assert_eq!(result, Err(Error::BadDescriptor), "a channel in a message");
    first.send(b"with", Some(&memory(1))).expect("there is room");
    let mut fillers = Vec::new();
    while let Ok(file) = File::open("/", OpenFlags::READ) {
        fillers.push(file);
    }
    assert_eq!(second.receive().err(), Some(Error::LimitReached));
    assert_eq!(Channel::pair().err(), Some(Error::LimitReached));
    assert_eq!(SharedMemory::new(1).err(), Some(Error::LimitReached));
    drop(fillers);
    let message = second.receive().expect("the message is still there");
    assert!(message.bytes() == b"with" && message.attached.is_some());
    for number in 0..CHANNEL_MESSAGES as u8 {
        second.send(&[number; MESSAGE_BYTES], None).expect("there is room");
    }
    assert_eq!(second.send(b"x", None), Err(Error::WouldBlock));
    drop(second);
    for number in 0..CHANNEL_MESSAGES as u8 {
        assert_eq!(first.receive().expect("it was sent").bytes(), [number; MESSAGE_BYTES]);
    }
    assert_eq!(first.receive().err(), Some(Error::BrokenPipe));
    assert_eq!(first.send(b"x", None), Err(Error::BrokenPipe));
}

fn shared_memory_has_limits() {
    assert_eq!(SharedMemory::new(0).err(), Some(Error::InvalidArgument));
    for byte_length in [SHARED_BYTES + 1, u64::MAX] {
        assert_eq!(SharedMemory::new(byte_length).err(), Some(Error::LimitReached));
    }
    let mut objects = Vec::new();
    while let Ok(object) = SharedMemory::new(SHARED_BYTES / 8) {
        objects.push(object);
    }
    assert!((2..=8).contains(&objects.len()), "{} objects", objects.len());
}

fn mappings_keep_their_access() {
    let object = memory(2 * PAGE);
    let writable = object.map(MapAccess::ReadWrite).expect("it can be mapped");
    let read_only = object.map(MapAccess::ReadOnly).expect("it can be mapped");
    let fill = |address: u64, length: u64| {
        // SAFETY: the memory is only used through volatile accesses.
        unsafe { call(Call::Random, [address, length]) }
    };
    let address = |mapping: &user::shared_memory::Mapping| mapping.start().addr().get() as u64;
    assert_eq!(fill(address(&writable) + PAGE, 16), Ok(0));
    assert_ne!([0, 1, 2, 3].map(|index| read_only.read(PAGE as usize / 4 + index)), [0; 4]);
    assert_eq!(fill(address(&read_only), 1), Err(Error::BadAddress));
    let unmap = |call_number, arguments: [u64; 2]| {
        // SAFETY: nothing is taken away, because the arguments are wrong.
        unsafe { call(call_number, arguments) }
    };
    let start = address(&writable);
    assert_eq!(unmap(Call::Unmap, [start, PAGE]), Err(Error::InvalidArgument));
    for wrong in [0, start + 1, start + PAGE, u64::MAX] {
        assert_eq!(unmap(Call::UnmapSharedMemory, [wrong, 0]), Err(Error::InvalidArgument));
    }
    assert_eq!(
        unmap(Call::MapSharedMemory, [object.descriptor().into(), 2]),
        Err(Error::InvalidArgument)
    );
    drop(object);
    writable.write(0, 7);
    assert_eq!(read_only.read(0), 7, "mappings outlive the descriptor");
    drop(writable);
    assert_eq!(fill(start, 1), Err(Error::BadAddress), "it is gone");
}

fn ready(entry: &RawPollEntry) -> Readiness {
    Readiness::from_bits(entry.ready).expect("the kernel writes only known bits")
}

fn a_poll_waits_for_all_kinds() {
    let both = Readiness::READABLE | Readiness::WRITABLE;
    let (own, other) = pair();
    let pipe = Pipe::new().expect("there are free pipes");
    let reader = pipe.reader.descriptor() as u32;
    let mut entries =
        [entry(own.descriptor(), Readiness::READABLE), entry(reader, Readiness::READABLE)];
    let before = system::clock();
    assert_eq!(poll(&mut entries, SHORT), Ok(0));
    assert!(system::clock() - before >= Duration::from_millis(30));
    assert_eq!(poll(&mut entries, WaitLimit::AtMost(Duration::ZERO)), Ok(0));

    let writer = start(&["exit", "0"], [NONE, pipe.writer.descriptor() as u32, NONE]);
    pipe.writer.write_all(b"x").expect("there is room");
    assert_eq!(poll(&mut entries, PATIENCE), Ok(1));
    assert_eq!((entries[0].ready, ready(&entries[1])), (0, Readiness::READABLE));
    expect_end(writer, SUCCESS);
    drop(pipe.writer);
    pipe.reader.read(&mut [0; 1]).expect("there is a byte");
    assert_eq!(poll(&mut entries, PATIENCE), Ok(1));
    assert_eq!(ready(&entries[1]), Readiness::READABLE | Readiness::CLOSED);

    let mut unasked = [entry(own.descriptor(), Readiness::NONE)];
    assert_eq!(poll(&mut unasked, SHORT), Ok(0));
    let mut writable = [entry(own.descriptor(), both)];
    assert_eq!((poll(&mut writable, PATIENCE), ready(&writable[0])), (Ok(1), Readiness::WRITABLE));
    drop(other);
    assert_eq!((poll(&mut unasked, PATIENCE), ready(&unasked[0])), (Ok(1), Readiness::CLOSED));
}

fn a_poll_checks_everything_first() {
    let (own, _other) = pair();
    let good = entry(own.descriptor(), Readiness::WRITABLE);
    let directory = File::open_to_read("/").expect("it is there");
    let file = entry(directory.descriptor() as u32, Readiness::READABLE);
    assert_eq!(poll(&mut [good, file], WaitLimit::Forever), Err(Error::BadDescriptor));
    assert_eq!(
        poll(&mut [good, entry(4000, Readiness::NONE)], PATIENCE),
        Err(Error::BadDescriptor)
    );
    let unknown = RawPollEntry { wanted: 8, ..good };
    assert_eq!(poll(&mut [good, unknown], PATIENCE), Err(Error::InvalidArgument));
    let mut many = vec![good; POLL_ENTRIES + 1];
    assert_eq!(poll(&mut many, PATIENCE), Err(Error::TooLong));
    assert_eq!(poll(&mut many[..POLL_ENTRIES], PATIENCE), Ok(POLL_ENTRIES));
}

/// A program at a terminal of its own.
fn at_terminal<'a>(role: &'a [&'a str], side: &File) -> Command<'a> {
    let side = side.descriptor() as u32;
    command(role, [side; 3]).group(Group::New).own_terminal(true)
}

/// Reads from the window until the text ends with `end`.
fn shown_until(window: &TerminalWindow, end: &str) -> String {
    let mut text = String::new();
    while !text.ends_with(end) {
        let mut entries = [entry(window.descriptor(), Readiness::READABLE)];
        assert_eq!(poll(&mut entries, PATIENCE), Ok(1), "{text:?} doesn't end with {end:?}");
        let mut part = [0; 64];
        let count = window.read(&mut part).expect("the window can read");
        assert!(count > 0, "the programs have ended after {text:?}");
        text.push_str(core::str::from_utf8(&part[..count]).expect("it is ASCII"));
    }
    text
}

fn a_window_is_the_terminal_of_its_programs() {
    for (columns, rows) in [(19, 25), (513, 25), (80, 3), (80, 257), (u64::MAX, u64::MAX)] {
        assert_eq!(TerminalWindow::new(columns, rows).err(), Some(Error::InvalidArgument));
    }
    let (window, side) = TerminalWindow::new(80, 25).expect("there are free terminals");
    let wrong = command(&["copy"], [side.descriptor() as u32; 3]).own_terminal(true);
    assert_eq!(wrong.start(), Err(Error::InvalidArgument), "it needs a group of its own");
    let copier = at_terminal(&["copy"], &side).start().expect("it can start");
    window.send_keys(b"one\r").expect("keys never wait");
    assert_eq!(shown_until(&window, "one\none\n"), "one\none\n");
    window.send_keys(b"tw").expect("keys never wait");
    assert_eq!(shown_until(&window, "tw"), "tw");
    window.resize(40, 10).expect("the size is allowed");
    assert_eq!(window.resize(1, 1), Err(Error::InvalidArgument));
    window.send_keys(b"o\r").expect("keys never wait");
    assert!(shown_until(&window, "two\n").contains('o'));
    window.send_keys(&[b'y'; 5000]).expect("what doesn't fit is dropped");
    window.send_keys(b"\x04").expect("keys never wait");
    terminate(copier).expect("it is the program of this one");
    expect_end(copier, ExitStatus::Terminated);

    let shell = at_terminal(&["wait"], &side).start().expect("nobody uses the terminal any more");
    system::sleep(TIME_TO_START);
    window.send_keys(b"\x03").expect("keys never wait");
    system::sleep(TIME_TO_START);
    let shell_runs = user::process::list().any(|entry| {
        entry.is_ok_and(|entry| entry.id == shell && user::process::is_running(&entry))
    });
    assert!(shell_runs, "Ctrl+C doesn't end the program that owns the terminal");
    drop(side);
    drop(window);
    expect_end(shell, ExitStatus::Terminated);
}

/// Says how long the secret is, but not what.
fn tell_secret() -> Result<(), Error> {
    let (input, output) = (File::from_descriptor(0), File::from_descriptor(1));
    let mut line = [0; 100];
    let count = read_secret(&input, &mut line)?;
    assert_eq!(&line[..count], b"hidden\n");
    output.write_all(format!("{count}\n").as_bytes())?;
    let count = input.read(&mut line)?;
    output.write_all(&line[..count])
}

fn nobody_sees_a_secret() {
    let (window, side) = TerminalWindow::new(80, 25).expect("there are free terminals");
    let reader = at_terminal(&["desktop-secret"], &side).start().expect("it can start");
    window.send_keys(b"hidxx\x7f\x7fden\r").expect("keys never wait");
    assert_eq!(shown_until(&window, "7\n"), "\n7\n");
    window.send_keys(b"\x1b[Aplain\r").expect("keys never wait");
    assert_eq!(shown_until(&window, "plain\nplain\n"), "plain\nplain\n");
    expect_end(reader, SUCCESS);
    drop(side);
    let mut rest = [0; 10];
    assert_eq!(window.read(&mut rest), Ok(0), "nobody can write any more");
}

fn the_end_of_a_window_ends_its_programs() {
    let (window, side) = TerminalWindow::new(80, 25).expect("there are free terminals");
    let children: Vec<u64> = [&["read"][..], &["flood"]]
        .into_iter()
        .enumerate()
        .map(|(index, role)| {
            let first = at_terminal(role, &side);
            let (_, spare) = TerminalWindow::new(80, 25).expect("there are free terminals");
            // Only one program can own the terminal, so the other one has a terminal without a window.
            let command = if index == 0 { first } else { at_terminal(role, &spare) };
            command.start()
        })
        .filter_map(Result::ok)
        .collect();
    assert_eq!(children.len(), 1, "a terminal without a window can't be given away");
    let waiting = at_terminal(&["wait"], &side).start().expect("the system can take it over");
    system::sleep(TIME_TO_START);
    drop(window);
    let status = wait(children[0]).expect("it is a child");
    assert!(matches!(status, ExitStatus::Terminated | ExitStatus::Exited(_)), "{status:?}");
    expect_end(waiting, ExitStatus::Terminated);
    assert_eq!(side.write_all(b"x"), Err(Error::BrokenPipe));
    assert_eq!(side.read(&mut [0; 1]), Ok(0));
}

fn only_one_program_has_the_display() {
    let display = Display::open().expect("the machine has a screen");
    assert_eq!(Display::open().err(), Some(Error::Busy));
    let size = display.size();
    let byte_length = u64::from(size.width) * u64::from(size.height) * 4;
    let image = memory(byte_length);
    let whole = RawRectangle { x: 0, y: 0, width: size.width, height: size.height };
    let corner = RawRectangle { x: size.width - 1, y: size.height - 1, width: 1, height: 1 };
    assert_eq!(display.present(&image, &[whole, corner]), Ok(()));
    let outside = [
        RawRectangle { width: 0, ..corner },
        RawRectangle { height: 0, ..corner },
        RawRectangle { width: 2, ..corner },
        RawRectangle { height: 2, ..corner },
        RawRectangle { x: u32::MAX, width: u32::MAX, ..corner },
        RawRectangle { y: u32::MAX, ..corner },
    ];
    for bad in outside {
        assert_eq!(display.present(&image, &[corner, bad]), Err(Error::InvalidArgument), "{bad:?}");
    }
    for wrong in [byte_length + PAGE, PAGE] {
        assert_eq!(display.present(&memory(wrong), &[corner]), Err(Error::InvalidArgument));
    }
    let mut events = [RawInputEvent::default(); INPUT_EVENTS];
    assert_eq!(display.read_input(&mut events).map(<[_]>::len), Ok(0));
    assert_eq!(poll(&mut [entry(display.descriptor(), Readiness::READABLE)], SHORT), Ok(0));
    drop(display);
    drop(Display::open().expect("it was given back"));
}

fn users_are_kept_apart() {
    const SECRET: &str = "/desktop-secret";
    assert_eq!(user_id(), (SYSTEM_USER, SYSTEM_USER));
    File::create(SECRET).and_then(|file| file.write_all(b"text")).expect("the system can write");
    set_access(SECRET, None, Some(Mode::PRIVATE_FILE)).expect("the system can");
    let start_as_user = |role| command(role, [NONE; 3]).user(USER).session(Session::New).start();
    let child = start_as_user(&["desktop-user"]).expect("the system can choose the user");
    expect_end(child, SUCCESS);
    let victim = start(&["sleep"], [NONE; 3]);
    let number = format!("{victim}");
    let attacker = start_as_user(&["terminate", &number]).expect("the system can choose the user");
    expect_end(attacker, failed_with(Error::NotPermitted));
    terminate(victim).expect("the system can");
    expect_end(victim, ExitStatus::Terminated);
    user::files::remove(SECRET).expect("the system can");
}

/// What a program sees that runs as a user.
fn check_user() {
    assert_eq!(user_id(), (USER, SYSTEM_USER));
    assert_eq!(Display::open().err(), Some(Error::NotPermitted));
    let refused = Err(Error::NotPermitted);
    let exit = || command(&["exit", "0"], [NONE; 3]);
    assert_eq!(exit().user(SYSTEM_USER).start(), Err(Error::NotPermitted));
    assert_eq!(exit().user(USER).start(), refused);
    assert_eq!(exit().session(Session::New).start(), refused);
    assert_eq!(exit().session(Session::Of(system::process_id())).start(), refused);
    expect_end(exit().start().expect("it can start its own"), SUCCESS);
    assert_eq!(File::open_to_read("/desktop-secret").err(), Some(Error::NotPermitted));
    assert_eq!(File::create("/new").err(), Some(Error::NotPermitted));
    assert_eq!(set_access("/desktop-secret", Some(USER), None), Err(Error::NotPermitted));
    let status = status("/desktop-secret").expect("the directory can be passed");
    assert_eq!((status.owner, status.mode), (SYSTEM_USER, Mode::PRIVATE_FILE));
}

fn random_numbers_differ() {
    let mut parts = Vec::new();
    for _ in 0..200 {
        let mut part = [0; 16];
        random(&mut part).expect("there are always numbers");
        parts.push(part);
    }
    parts.sort_unstable();
    assert!(parts.windows(2).all(|pair| pair[0] != pair[1]));
    let mut long = vec![0; RANDOM_BYTES + 1];
    let arguments = [long.as_mut_ptr() as u64, long.len() as u64];
    // SAFETY: the kernel writes only to `long`, if at all.
    assert_eq!(unsafe { call(Call::Random, arguments) }, Err(Error::TooLong));
}

fn tables_can_be_filled() {
    let mut channels = Vec::new();
    while channels.len() < CHANNELS / 2 {
        match Channel::pair() {
            Ok(pair) => channels.push(pair),
            Err(error) => panic!("{} channels, then {error:?}", channels.len()),
        }
    }
    drop(channels);
    let mut windows = Vec::new();
    let error = loop {
        match TerminalWindow::new(80, 25) {
            Ok(terminal) => windows.push(terminal),
            Err(error) => break error,
        }
    };
    assert_eq!((error, windows.len()), (Error::LimitReached, TERMINALS));
    drop(windows);
    let (own, other) = pair();
    let mappings: Vec<_> = {
        let object = memory(1);
        own.send(b"x", Some(&object)).expect("there is room");
        core::iter::from_fn(|| object.map(MapAccess::ReadOnly).ok()).collect()
    };
    assert_eq!(mappings.len(), SHARED_OBJECTS);
    // The message and what it carries go with the channel.
    drop((own, other));
}
