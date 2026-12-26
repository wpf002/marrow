//! Tests of descriptors, pipes, arguments and the ends of processes. The program `processes` checks
//! what programs see, and the kernel does what only it can.

mod keys;

pub use keys::terminal;

use super::files::on_root;
use super::user::{AllFrames, Resources, ends_with, run, start as start_plain};
use crate::descriptors::{self, Descriptor};
use crate::fs::path::Path;
use crate::memory::stack::KernelStack;
use crate::process::table::{Parent, Relations};
use crate::process::{self, Argument, ProcessId, Setup, SpawnError};
use crate::terminal::{self, TerminalId};
use crate::{error, fs, info, log, programs, task, time};
use abi::limits::TRANSFER_BYTES;
use abi::{Error, ExitStatus, FIRST_USER, Mode, OpenFlags, SYSTEM_USER};
use alloc::vec::Vec;
use core::iter;
use core::time::Duration;
use usertests::exiter;
use usertests::processes::{FILE, scenario};

const PROGRAM: &str = "processes";
const SUCCESS: ExitStatus = ExitStatus::Exited(0);

/// Puts a copy of the program where `Start` finds it.
fn install_program() -> Result<(), Error> {
    let program = programs::find(PROGRAM).ok_or(Error::NoSuchProgram)?;
    fs::with_root(|root| {
        let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE;
        let mut file = root.open(SYSTEM_USER, Path::parse(FILE.as_bytes())?, flags)?;
        for part in program.file.chunks(TRANSFER_BYTES) {
            root.transfer_buffer(part.len()).copy_from_slice(part);
            file.position = root.write(&file, part.len())?;
        }
        root.set_access(SYSTEM_USER, Path::parse(FILE.as_bytes())?, None, Some(Mode::PROGRAM))?;
        root.sync()
    })
}

fn on_installed(test: impl FnOnce() -> bool) -> bool {
    on_root(|| {
        install_program()
            .inspect_err(|error| error!("processes: can't install the program: {error:?}"))
            .is_ok()
            && test()
    })
}

/// Runs `test` with the program in the root filesystem, and compares what is free before and after.
fn with_program(test: impl FnOnce() -> bool) -> bool {
    on_installed(|| {
        let Some(before) = Resources::after_peak() else { return false };
        test() && before.come_back("processes")
    })
}

fn play(number: u64) -> bool {
    run(PROGRAM, number, SUCCESS)
}

/// Starts the program as the one that has the terminal.
fn start_at_terminal(number: u64, is_init: bool) -> Option<ProcessId> {
    let relations =
        Relations { takes_foreground: true, is_init, ..Relations::child_of(Parent::Kernel) };
    let descriptors = [Some(Descriptor::Terminal(TerminalId::MACHINE)); 3];
    let setup = Setup {
        relations,
        descriptors,
        argument: Argument::Number(number),
        before_program: process::do_nothing,
    };
    process::spawn_embedded(PROGRAM, &setup)
        .inspect_err(|error| error!("processes: {number} didn't start: {error}"))
        .ok()
}

pub fn start() -> bool {
    with_program(|| play(scenario::START))
}

pub fn pipes() -> bool {
    with_program(|| play(scenario::PIPES) && pipes_without_memory())
}

/// The last program that finds no room for itself leaves too little for the buffer of a pipe.
fn pipes_without_memory() -> bool {
    let mut frames = AllFrames::take();
    loop {
        match process::spawn(PROGRAM, scenario::PIPES_WITHOUT_MEMORY) {
            Ok(child) => return ends_with(child, SUCCESS),
            Err(SpawnError::OutOfMemory) if frames.release(1) => {}
            Err(error) => {
                error!("process-pipes: a start without memory gives {error}");
                return false;
            }
        }
    }
}

pub fn terminate() -> bool {
    with_program(|| strangers_are_safe() && keys::states_can_be_ended() && bomb_ends())
}

/// A process of another user, which `Terminate` must not reach.
fn strangers_are_safe() -> bool {
    const MILLISECONDS: u32 = 1500;
    const CODE: i32 = 12;
    let Some(stranger) = start_plain("exiter", exiter::argument(MILLISECONDS, CODE)) else {
        return false;
    };
    let relations = Relations { user: Some(FIRST_USER), ..Relations::child_of(Parent::Kernel) };
    let setup = Setup {
        relations,
        ..Setup::simple(Parent::Kernel, scenario::TERMINATE_STRANGER | stranger.get())
    };
    let user = process::spawn_embedded(PROGRAM, &setup)
        .inspect_err(|error| error!("process-terminate: no program of a user: {error}"));
    user.is_ok_and(|user| ends_with(user, SUCCESS)) && ends_with(stranger, ExitStatus::Exited(CODE))
}

/// Programs that start each other for ever all end with one key.
fn bomb_ends() -> bool {
    const TIME_TO_SPREAD: Duration = Duration::from_millis(1500);
    const TIME_TO_END: Duration = Duration::from_secs(20);
    const LEAST_PROCESSES: usize = 40;
    const ROUNDS: usize = 3;
    (0..ROUNDS).all(|_| {
        let Some(first) = start_at_terminal(scenario::BOMB, false) else { return false };
        task::sleep(TIME_TO_SPREAD);
        let count = process::count();
        terminal::press(TerminalId::MACHINE, ::terminal::Key::InterruptAll);
        info!("process-terminate: ended a bomb of {count} processes");
        // It ends because its child has. The others may still be on their way out.
        let has_ended = ends_with(first, SUCCESS);
        let end = time::now() + TIME_TO_END;
        while process::count() > 0 && time::now() < end {
            task::sleep(Duration::from_millis(20));
        }
        let left = process::count();
        if left > 0 || count < LEAST_PROCESSES {
            error!("process-terminate: {left} of the {count} processes are left");
        }
        has_ended && left == 0 && count >= LEAST_PROCESSES
    })
}

pub fn leaks() -> bool {
    with_program(|| {
        let Ok([reader, writer]) = descriptors::add_pipe(true) else { return false };
        let streams = [reader, writer, Descriptor::Terminal(TerminalId::MACHINE)];
        let all_hold = play(scenario::LEAKS)
            && starts_without_memory(streams)
            && starts_without_stacks(streams);
        [reader, writer].into_iter().for_each(descriptors::release);
        all_hold
    })
}

/// The program exits with the length of a block that has no arguments.
const COUNTED_BLOCK: ExitStatus = ExitStatus::Exited(1);

/// Starts the program with a block, streams and the foreground. `None` if there was too little memory
/// and nothing of the start is left.
fn try_start(streams: [Descriptor; 3]) -> Result<Option<ProcessId>, SpawnError> {
    let before = Resources::now();
    let relations = Relations { takes_foreground: true, ..Relations::child_of(Parent::Kernel) };
    // The program needs no memory of its own to count this.
    let argument = Argument::Block(b"x");
    let setup = Setup {
        relations,
        descriptors: streams.map(Some),
        argument,
        before_program: process::do_nothing,
    };
    match process::spawn_embedded(PROGRAM, &setup) {
        Ok(child) => Ok(Some(child)),
        Err(SpawnError::OutOfMemory) if before.are_back("a start without memory") => Ok(None),
        Err(error) => Err(error),
    }
}

/// Every step of a start fails once for lack of a frame.
fn starts_without_memory(streams: [Descriptor; 3]) -> bool {
    let mut frames = AllFrames::take();
    let mut failures = 0;
    loop {
        match try_start(streams) {
            Ok(Some(child)) => {
                info!("process-leaks: {failures} starts failed for lack of memory");
                return failures > 0 && ends_with(child, COUNTED_BLOCK);
            }
            Ok(None) if frames.release(1) => failures += 1,
            result => {
                error!("process-leaks: a start without memory gives {result:?}");
                return false;
            }
        }
    }
}

/// The last step that can fail is the thread, after everything else is there.
fn starts_without_stacks(streams: [Descriptor; 3]) -> bool {
    let stacks: Vec<_> = iter::from_fn(|| KernelStack::allocate(1).ok()).collect();
    let without = try_start(streams);
    drop(stacks);
    let with = try_start(streams);
    match (without, with) {
        (Ok(None), Ok(Some(child))) => ends_with(child, COUNTED_BLOCK),
        results => {
            error!("process-leaks: starts without and with stacks give {results:?}");
            false
        }
    }
}

pub fn init() -> bool {
    with_program(|| {
        start_at_terminal(scenario::INIT, true).is_some_and(|init| ends_with(init, SUCCESS))
    })
}

pub fn calls() -> bool {
    with_program(|| play(scenario::CALLS))
}

pub fn desktop_calls() -> bool {
    with_program(|| play(scenario::DESKTOP_CALLS))
}

pub fn desktop_leaks() -> bool {
    with_program(|| play(scenario::OBJECTS))
}

pub fn permissions() -> bool {
    with_program(|| play(scenario::USERS))
}

pub fn network_calls() -> bool {
    with_program(|| play(scenario::NETWORK_CALLS))
}

pub fn network_leaks() -> bool {
    with_program(|| play(scenario::NETWORK_LEAKS))
}

pub fn network_idle() -> bool {
    on_installed(|| play(scenario::NETWORK_IDLE))
}

/// The program logs what it has measured.
pub fn share() -> bool {
    on_installed(|| {
        log::finish_boot();
        terminal::start();
        [scenario::SHARE_OF_TERMINAL, scenario::SHARE_OF_LOG].into_iter().all(|number| {
            start_at_terminal(number, false).is_some_and(|child| ends_with(child, SUCCESS))
        })
    })
}
