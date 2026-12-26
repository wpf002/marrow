//! System calls: one function for each, which checks its arguments first. [`abi::Call`] says what
//! they do.

mod files;

use crate::log::{self, Level};
use crate::memory::user_buffer::{UserBuffer, copy_from_user};
use crate::process::log_lines::ProgramText;
use crate::process::table::Parent;
use crate::process::{self, ProcessId, SpawnError};
use crate::{task, time};
use abi::limits::{LOG_BYTES, NAME_BYTES};
use abi::{Call, Error, ExitStatus, RawExitStatus};
use core::time::Duration;

type CallResult = Result<u64, Error>;

/// Carries out a call of the current process, with interrupts enabled, and returns what the program
/// finds in rax.
pub fn dispatch(number: u64, arguments: [u64; 6]) -> u64 {
    let [first, second, third, fourth, ..] = arguments;
    let result = match Call::from_number(number) {
        Some(Call::Exit) => process::end(ExitStatus::Exited(first as u32 as i32)),
        Some(Call::Log) => write_log(first, second),
        Some(Call::Yield) => yield_now(),
        Some(Call::Sleep) => sleep(first),
        Some(Call::ProcessId) => Ok(process::current().get()),
        Some(Call::Clock) => read_clock(),
        Some(Call::Map) => process::with_current_space(|space| space.map(first)),
        Some(Call::Unmap) => {
            process::with_current_space(|space| space.unmap(first, second)).map(|()| 0)
        }
        Some(Call::Spawn) => spawn(first, second, third),
        Some(Call::Wait) => wait(first, second),
        Some(Call::Open) => files::open(first, second, third),
        Some(Call::Close) => files::close(first),
        Some(Call::Read) => files::read(first, second, third),
        Some(Call::Write) => files::write(first, second, third),
        Some(Call::Seek) => files::seek(first, second, third),
        Some(Call::Status) => files::status(first, second, third),
        Some(Call::StatusOfOpen) => files::status_of_open(first, second),
        Some(Call::ReadDirectory) => files::read_directory(first, second),
        Some(Call::MakeDirectory) => files::make_directory(first, second),
        Some(Call::Remove) => files::remove(first, second),
        Some(Call::Rename) => files::rename(first, second, third, fourth),
        Some(Call::Sync) => files::sync(),
        Some(Call::SpawnFile) => files::spawn_file(first, second, third),
        Some(
            Call::Start
            | Call::WaitAny
            | Call::Terminate
            | Call::Pipe
            | Call::ReadLine
            | Call::NextProcess,
        )
        | None => Err(Error::UnknownCall),
    };
    abi::encode_result(result)
}

/// Copies a buffer of the program to the start of `storage`, if it is no longer than that.
fn read_bytes(address: u64, byte_length: u64, storage: &mut [u8]) -> Result<&[u8], Error> {
    let byte_length = usize::try_from(byte_length).map_err(|_| Error::TooLong)?;
    let bytes = storage.get_mut(..byte_length).ok_or(Error::TooLong)?;
    copy_from_user(address, bytes)?;
    Ok(bytes)
}

fn write_log(address: u64, byte_length: u64) -> CallResult {
    let mut storage = [0; LOG_BYTES];
    let text = ProgramText(read_bytes(address, byte_length, &mut storage)?);
    let (id, program) = (process::current(), process::current_program());
    log::write(Level::User, format_args!("{id} {program}: {text}"));
    Ok(0)
}

fn yield_now() -> CallResult {
    task::yield_now();
    Ok(0)
}

fn sleep(nanoseconds: u64) -> CallResult {
    task::sleep(Duration::from_nanos(nanoseconds));
    Ok(0)
}

fn read_clock() -> CallResult {
    let since_start = time::now().duration_since(time::Instant::from_nanoseconds(0));
    Ok(since_start.as_nanos() as u64)
}

fn spawn(name: u64, name_length: u64, argument: u64) -> CallResult {
    let mut storage = [0; NAME_BYTES];
    let name = read_bytes(name, name_length, &mut storage)?;
    let name = str::from_utf8(name).map_err(|_| Error::NoSuchProgram)?;
    let parent = Parent::Process(process::current());
    started(process::spawn_child(parent, name, argument))
}

/// What the parent gets after a start.
fn started(child: Result<ProcessId, SpawnError>) -> CallResult {
    let child = child.map_err(|error| match error {
        SpawnError::NoSuchProgram => Error::NoSuchProgram,
        SpawnError::File(error) => error,
        SpawnError::Executable(_) => Error::BadExecutable,
        SpawnError::TooManyPages | SpawnError::LimitReached => Error::LimitReached,
        SpawnError::OutOfMemory => Error::OutOfMemory,
    })?;
    Ok(child.get())
}

/// Gives up the child only once the program has its status.
fn wait(child: u64, status_address: u64) -> CallResult {
    let buffer = UserBuffer::writable(status_address, size_of::<RawExitStatus>())?;
    let (parent, child) = (Parent::Process(process::current()), ProcessId::from_number(child));
    let status = process::wait_for_end(parent, child).ok_or(Error::NoSuchChild)?;
    buffer.write(&RawExitStatus::from(status).to_bytes())?;
    process::release(parent, child);
    Ok(0)
}
