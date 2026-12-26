//! The roles of the programs that a scenario starts.

use crate::desktop;
use crate::network;
use crate::objects;
use crate::program::{NONE, command, start};
use crate::stream::Stream;
use crate::users;
use abi::{Call, Error, OpenFlags};
use alloc::vec;
use alloc::vec::Vec;
use core::hint;
use core::time::Duration;
use user::arguments::Arguments;
use user::files::{File, sync};
use user::process::{Group, Pipe, WaitLimit, terminate, wait, wait_any};
use user::system;
use usertests::files::fill_pattern;

const PIECE: usize = 5000;
const SEED: u64 = 0xac70;

/// Returns the exit code. An error becomes its number.
pub fn play(block: &'static [u8]) -> i32 {
    let Some(arguments) = Arguments::parse(block) else { return check_filler(block) };
    let number = |index: usize| -> u64 {
        arguments.rest[index].parse().expect("the scenario passes a number")
    };
    let result = match arguments.rest[0] {
        "exit" => return number(1) as i32,
        "sleep" => loop {
            system::sleep(Duration::from_secs(1000));
        },
        "spin" => loop {
            hint::spin_loop();
        },
        "log" => loop {
            system::log(&[b'x'; 100]);
        },
        "echo-block" => echo_block(block),
        "copy" => copy(),
        "show" => show_memory(number(1)),
        "produce" => produce(number(1)),
        "consume" => consume(number(1)),
        "position" => read_ten_bytes(),
        "flood" => flood(78),
        // Almost as wide as the screen, so every line changes every cell when it scrolls.
        "flood-wide" => flood(159),
        "wait" => wait(start(&["sleep"], [NONE; 3])).map(drop),
        "wait-any" => {
            start(&["sleep"], [NONE; 3]);
            wait_any(WaitLimit::Forever).map(drop)
        }
        "disk" => use_disk(),
        "bomb" => explode(),
        "bomb-below" => wait(start(&["bomb"], [NONE; 3])).map(drop),
        "hold-pipes" => hold_pipes(number(1) as usize),
        "terminate" => terminate(number(1)),
        "terminate-self" => terminate(system::process_id()),
        "orphans" => {
            leave_orphans(number(1));
            Ok(())
        }
        "orphan-makers" => make_orphans(number(1), number(2)),
        "read" => Stream(0).read(&mut [0; 10]).map(drop),
        "take-foreground" => command(&["exit", "0"], [0, 1, 2])
            .group(Group::New)
            .in_foreground(true)
            .start()
            .map(drop),
        "objects-ask" => objects::ask(),
        "objects-hold" => objects::hold(arguments.rest[1]),
        role if role.starts_with("users-") => users::play(role),
        role if role.starts_with("desktop-") => desktop::play(role),
        role if role.starts_with("network-") => network::play(role, number(1)),
        role => panic!("unknown role {role}"),
    };
    result.map_or_else(|error| error as i64 as i32, |()| 0)
}

/// A block that isn't a list of arguments has the same byte everywhere. What follows it is zero.
fn check_filler(block: &[u8]) -> i32 {
    let end = block.as_ptr() as usize + block.len();
    let rest = end.next_multiple_of(abi::layout::PAGE_SIZE as usize) - end;
    // SAFETY: the kernel maps whole pages.
    let rest = unsafe { core::slice::from_raw_parts(end as *const u8, rest) };
    let is_whole = block.iter().all(|&byte| byte == block[0]) && rest.iter().all(|&byte| byte == 0);
    if is_whole { block.len() as i32 } else { -1 }
}

fn echo_block(block: &[u8]) -> Result<(), Error> {
    Stream(1).write_all(block)
}

fn copy() -> Result<(), Error> {
    let mut buffer = [0; PIECE];
    loop {
        match Stream(0).read(&mut buffer)? {
            0 => return Ok(()),
            count => Stream(1).write_all(&buffer[..count])?,
        }
    }
}

fn produce(byte_length: u64) -> Result<(), Error> {
    let mut buffer = vec![0; PIECE];
    let mut offset = 0;
    while offset < byte_length {
        let count = buffer.len().min((byte_length - offset) as usize);
        fill_pattern(SEED, offset, &mut buffer[..count]);
        Stream(1).write_all(&buffer[..count])?;
        offset += count as u64;
    }
    Ok(())
}

fn consume(byte_length: u64) -> Result<(), Error> {
    // Not a divisor of what the producer writes or of what a pipe holds.
    let (mut buffer, mut expected) = (vec![0; 777], vec![0; 777]);
    let mut offset = 0;
    loop {
        let count = Stream(0).read(&mut buffer)?;
        if count == 0 {
            assert_eq!(offset, byte_length, "the data ends early or late");
            return Ok(());
        }
        fill_pattern(SEED, offset, &mut expected[..count]);
        assert!(buffer[..count] == expected[..count], "wrong data after {offset}");
        offset += count as u64;
    }
}

/// Writes what this program has at an address, if it has anything.
fn show_memory(address: u64) -> Result<(), Error> {
    const BYTES: u64 = 4096;
    // SAFETY: the kernel only reads the memory, after a check.
    unsafe { system::call(Call::Write, [1, address, BYTES]) }.map(drop)
}

fn read_ten_bytes() -> Result<(), Error> {
    let mut buffer = [0; 10];
    assert_eq!(Stream(0).read(&mut buffer)?, buffer.len());
    Stream(1).write_all(&buffer)
}

/// Writes lines without end. Each cell of the screen changes with every line.
fn flood(columns: usize) -> Result<(), Error> {
    const LETTERS: usize = 26;
    let mut text = Vec::new();
    for line in 0..LETTERS {
        text.extend((0..columns).map(|column| b'a' + ((line + column) % LETTERS) as u8));
        text.push(b'\n');
    }
    loop {
        Stream(1).write_all(&text)?;
    }
}

/// Starts processes that leave orphans, waits for them, and stays.
fn make_orphans(parents: u64, orphans: u64) -> Result<(), Error> {
    let parents: Vec<_> = (0..parents)
        .map(|_| start(&["orphans", &alloc::format!("{orphans}")], [NONE; 3]))
        .collect();
    for parent in parents {
        wait(parent)?;
    }
    loop {
        system::sleep(Duration::from_secs(1));
    }
}

/// Makes that many pipes, even if it has to try again, and keeps them.
fn hold_pipes(count: usize) -> ! {
    let mut pipes = Vec::new();
    loop {
        if pipes.len() < count {
            pipes.extend(Pipe::new());
        }
        system::sleep(Duration::from_millis(5));
    }
}

/// Writes, reads and syncs over and over.
fn use_disk() -> Result<(), Error> {
    let path = alloc::format!("/disk-{}", system::process_id());
    let mut buffer = vec![1; 60_000];
    loop {
        File::create(&path)?.write_all(&buffer)?;
        sync()?;
        File::open(&path, OpenFlags::READ)?.read_all(&mut buffer)?;
    }
}

/// Every copy starts copies in groups of their own for as long as it lives.
fn explode() -> Result<(), Error> {
    loop {
        match command(&["bomb"], [NONE; 3]).group(Group::New).start() {
            Ok(_) | Err(Error::LimitReached | Error::OutOfMemory) => system::yield_now(),
            Err(error) => return Err(error),
        }
    }
}

/// Ends while half of its children run and the others have ended, or are about to.
fn leave_orphans(count: u64) {
    for number in 0..count {
        start(if number % 2 == 0 { &["exit", "0"] } else { &["sleep"] }, [NONE; 3]);
    }
    system::sleep(Duration::from_millis(20));
}
