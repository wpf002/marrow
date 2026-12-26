//! The files, pipes, channels and shared memory of all processes.

use super::channel::{ChannelEnd, ChannelTable};
use super::pipe::{self, End, PipeId, PipeTable, Step};
use super::{Descriptor, display};
use crate::fs::open_files::{OpenFile, OpenFileId, OpenFileTable};
use crate::memory;
use crate::memory::objects::ObjectId;
use crate::memory::shared_memory;
use crate::memory::user_buffer::UserBuffer;
use crate::net::sockets;
use crate::sync::SpinLock;
use crate::task::{Interrupted, WaitQueue, notify_pollers};
use crate::terminal::{self, Side};
use abi::limits::PIPE_BYTES;
use abi::{Error, Readiness};
use marrowfs::NodeId;

static FILES: SpinLock<OpenFileTable> = SpinLock::new(OpenFileTable::EMPTY);
static PIPES: SpinLock<PipeTable> = SpinLock::new(PipeTable::EMPTY);
static CHANNELS: SpinLock<ChannelTable<ObjectId>> = SpinLock::new(ChannelTable::EMPTY);
/// For each pipe, the threads that wait for the other end to do something.
static PIPE_WAITERS: [WaitQueue; pipe::CAPACITY] = [const { WaitQueue::new() }; pipe::CAPACITY];

/// Adds a reference, which a later [`release`] must drop.
pub fn retain(descriptor: Descriptor) {
    match descriptor {
        Descriptor::File(id) => FILES.lock().retain(id),
        Descriptor::Terminal(id) => terminal::retain(id, Side::Program),
        Descriptor::TerminalWindow(id) => terminal::retain(id, Side::Window),
        Descriptor::PipeReader(id) => PIPES.lock().retain(id, End::Reader),
        Descriptor::PipeWriter(id) => PIPES.lock().retain(id, End::Writer),
        Descriptor::Channel(end) => CHANNELS.lock().retain(end),
        Descriptor::SharedMemory(id) => shared_memory::retain(id),
        Descriptor::Display => display::retain(),
        Descriptor::Socket(socket) => sockets::retain(socket),
    }
}

/// Drops a reference, and what it leads to if that was the last one.
pub fn release(descriptor: Descriptor) {
    match descriptor {
        Descriptor::File(id) => FILES.lock().release(id),
        Descriptor::Terminal(id) => terminal::release(id, Side::Program),
        Descriptor::TerminalWindow(id) => terminal::release(id, Side::Window),
        Descriptor::PipeReader(id) => release_pipe(id, End::Reader),
        Descriptor::PipeWriter(id) => release_pipe(id, End::Writer),
        Descriptor::Channel(end) => release_channel_end(end),
        Descriptor::SharedMemory(id) => shared_memory::release(id),
        Descriptor::Display => display::release(),
        Descriptor::Socket(socket) => sockets::release(socket),
    }
}

fn release_pipe(id: PipeId, end: End) {
    let buffer = PIPES.lock().release(id, end);
    // The heap's lock isn't needed while the table is locked.
    drop(buffer);
    wake_pipe(id);
}

fn release_channel_end(end: ChannelEnd) {
    CHANNELS.lock().release(end);
    loop {
        let unreceivable = CHANNELS.lock().take_unreceivable(end);
        let Some(attached) = unreceivable else { break };
        attached.into_iter().for_each(shared_memory::release);
    }
    notify_pollers();
}

pub fn channel_count() -> usize {
    CHANNELS.lock().count()
}

/// Returns the ends of a new channel, each with the only reference.
pub fn add_channel() -> Result<[Descriptor; 2], Error> {
    Ok(CHANNELS.lock().insert()?.map(Descriptor::Channel))
}

/// As [`abi::Call::Send`]. The message gets a reference of its own to what it carries.
pub fn send(end: ChannelEnd, message: &[u8], attached: Option<ObjectId>) -> Result<(), Error> {
    CHANNELS.lock().send(end, message, attached)?;
    attached.into_iter().for_each(shared_memory::retain);
    notify_pollers();
    Ok(())
}

/// Returns the length of the oldest message and what it carries, for which the caller gets the
/// reference. `has_room` says whether it has a place for that.
pub fn receive(
    end: ChannelEnd,
    buffer: &UserBuffer,
    has_room: bool,
) -> Result<(usize, Option<ObjectId>), Error> {
    let received = CHANNELS.lock().receive(end, |message, has_attached| {
        if has_attached && !has_room {
            return Err(Error::LimitReached);
        }
        buffer.start(message.len()).write(message)
    })?;
    notify_pollers();
    Ok(received)
}

pub fn channel_readiness(end: ChannelEnd) -> Readiness {
    CHANNELS.lock().readiness(end)
}

/// What can be done with an end of a pipe.
pub fn pipe_readiness(id: PipeId, end: End) -> Readiness {
    let mut pipes = PIPES.lock();
    let pipe = pipes.get(id);
    let (is_ready, wanted, other) = match end {
        End::Reader => (pipe.is_readable(), Readiness::READABLE, End::Writer),
        End::Writer => (pipe.is_writable(), Readiness::WRITABLE, End::Reader),
    };
    let ready = if is_ready { wanted } else { Readiness::NONE };
    if pipe.is_closed(other) { ready | Readiness::CLOSED } else { ready }
}

/// Wakes all who wait for this pipe.
fn wake_pipe(id: PipeId) {
    PIPE_WAITERS[id.index()].wake_all();
    notify_pollers();
}

/// Returns a descriptor with the only reference.
pub fn add_file(file: OpenFile) -> Result<Descriptor, Error> {
    FILES.lock().insert(file).map(Descriptor::File).ok_or(Error::LimitReached)
}

pub fn file(id: OpenFileId) -> OpenFile {
    FILES.lock().get(id)
}

pub fn set_position(id: OpenFileId, position: u64) {
    FILES.lock().set_position(id, position);
}

/// Whether any process has the file or directory open.
pub fn is_open(node: NodeId) -> bool {
    FILES.lock().contains(node)
}

pub fn open_file_count() -> usize {
    FILES.lock().count()
}

pub fn pipe_count() -> usize {
    PIPES.lock().count()
}

/// Returns the reader and the writer of a new pipe, each with the only reference to its end.
/// `has_reserve` tells whether the last places are for the caller too.
pub fn add_pipe(has_reserve: bool) -> Result<[Descriptor; 2], Error> {
    if !PIPES.lock().has_room(has_reserve) {
        return Err(Error::LimitReached);
    }
    let buffer = memory::allocate_for_program(PIPE_BYTES).ok_or(Error::OutOfMemory)?;
    let added = PIPES.lock().insert(buffer, has_reserve);
    // Another thread may have taken the last place meanwhile.
    let id = added.map_err(|_buffer| Error::LimitReached)?;
    Ok([Descriptor::PipeReader(id), Descriptor::PipeWriter(id)])
}

/// As [`abi::Call::Read`] on a pipe. The caller has a reference to its reader.
pub fn read_pipe(id: PipeId, buffer: &UserBuffer) -> Result<usize, Error> {
    if buffer.is_empty() {
        return Ok(0);
    }
    let mut count = 0;
    while count < buffer.len() {
        let step = PIPES
            .lock()
            .get(id)
            .read(buffer.len() - count, |bytes| buffer.part(count, bytes.len()).write(bytes))?;
        match step {
            Step::Moved(moved) => count += moved,
            Step::MustWait if count == 0 => wait_for_pipe(id, |pipe| pipe.is_readable())?,
            Step::MustWait | Step::OtherEndClosed => break,
        }
    }
    wake_pipe(id);
    Ok(count)
}

/// As [`abi::Call::Write`] on a pipe. The caller has a reference to its writer.
pub fn write_pipe(id: PipeId, buffer: &UserBuffer) -> Result<usize, Error> {
    let mut count = 0;
    while count < buffer.len() {
        let step = PIPES
            .lock()
            .get(id)
            .write(buffer.len() - count, |room| buffer.part(count, room.len()).read(room))?;
        match step {
            Step::Moved(moved) => {
                count += moved;
                wake_pipe(id);
            }
            Step::MustWait => wait_for_pipe(id, |pipe| pipe.is_writable())?,
            Step::OtherEndClosed if count == 0 => return Err(Error::BrokenPipe),
            Step::OtherEndClosed => break,
        }
    }
    Ok(count)
}

fn wait_for_pipe(id: PipeId, is_ready: impl Fn(&pipe::Pipe) -> bool) -> Result<(), Error> {
    PIPE_WAITERS[id.index()]
        .wait_interruptibly(None, || is_ready(PIPES.lock().get(id)))
        .map(drop)
        .map_err(|Interrupted| Error::Interrupted)
}
