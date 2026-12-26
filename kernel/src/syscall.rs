//! System calls: one function for each, which checks its arguments first. [`abi::Call`] says what
//! they do.

mod desktop;
mod files;
mod network;
mod processes;

use crate::log::{self, Level};
use crate::memory::user_buffer::copy_from_user;
use crate::process;
use crate::process::log_lines::ProgramText;
use crate::task::Interrupted;
use crate::terminal::state::ReadKind;
use crate::{task, time};
use abi::limits::LOG_BYTES;
use abi::{Call, Error, ExitStatus};
use core::time::Duration;

/// A time limit that stands for none.
const NO_LIMIT: u64 = u64::MAX;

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
        Some(Call::Spawn) => processes::spawn(first, second, third),
        Some(Call::Wait) => processes::wait(first, second),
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
        Some(Call::SpawnFile) => processes::spawn_file(first, second, third),
        Some(Call::Start) => processes::start(first),
        Some(Call::WaitAny) => processes::wait_any(first, second),
        Some(Call::Terminate) => processes::terminate(first),
        Some(Call::Pipe) => files::pipe(first),
        Some(Call::ReadLine) => files::read_line(first, second, third, ReadKind::WithHistory),
        Some(Call::NextProcess) => processes::next_process(first, second),
        Some(Call::Connect) => network::connect(first, second),
        Some(Call::Listen) => network::listen(first, second),
        Some(Call::Accept) => network::accept(first, second),
        Some(Call::OpenDatagram) => network::open_datagram(first, second),
        Some(Call::SendTo) => network::send_to(first, second, third, fourth),
        Some(Call::ReceiveFrom) => network::receive_from(first, second, third, fourth),
        Some(Call::ShutDown) => network::shut_down(first),
        Some(Call::SetTimeout) => network::set_timeout(first, second),
        Some(Call::SocketAddresses) => network::socket_addresses(first, second),
        Some(Call::Resolve) => network::resolve(first, second, third, fourth),
        Some(Call::NetworkStatus) => network::status(first),
        Some(Call::ConfigureNetwork) => network::configure(first),
        Some(Call::Poll) => desktop::poll(first, second, third),
        Some(Call::CreateChannel) => desktop::create_channel(first),
        Some(Call::Send) => desktop::send(first, second, third, fourth),
        Some(Call::Receive) => desktop::receive(first, second, third),
        Some(Call::CreateSharedMemory) => desktop::create_shared_memory(first),
        Some(Call::MapSharedMemory) => desktop::map_shared_memory(first, second),
        Some(Call::UnmapSharedMemory) => desktop::unmap_shared_memory(first),
        Some(Call::OpenDisplay) => desktop::open_display(first),
        Some(Call::Present) => desktop::present(first, second, third, fourth),
        Some(Call::ReadInput) => desktop::read_input(first, second, third),
        Some(Call::CreateTerminal) => desktop::create_terminal(first, second, third),
        Some(Call::ResizeTerminal) => desktop::resize_terminal(first, second, third),
        Some(Call::ReadSecret) => files::read_line(first, second, third, ReadKind::Secret),
        Some(Call::SetAccess) => files::set_access(first, second, third, fourth),
        Some(Call::UserId) => processes::user_id(),
        Some(Call::Random) => desktop::random(first, second),
        None => Err(Error::UnknownCall),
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

/// A line can take most of a time slice, so other threads run after each.
fn write_log(address: u64, byte_length: u64) -> CallResult {
    let mut storage = [0; LOG_BYTES];
    let text = ProgramText(read_bytes(address, byte_length, &mut storage)?);
    let (id, program) = (process::current(), process::current_program());
    log::write(Level::User, format_args!("{id} {program}: {text}"));
    yield_now()
}

fn yield_now() -> CallResult {
    task::yield_now();
    Ok(0)
}

fn sleep(nanoseconds: u64) -> CallResult {
    task::sleep_interruptibly(Duration::from_nanos(nanoseconds))
        .map(|()| 0)
        .map_err(|Interrupted| Error::Interrupted)
}

fn read_clock() -> CallResult {
    let since_start = time::now().duration_since(time::Instant::from_nanoseconds(0));
    Ok(since_start.as_nanos() as u64)
}
