//! The files and pipes of all processes.

use super::Descriptor;
use super::pipe::{self, End, PipeId, PipeTable, Step};
use crate::fs::open_files::{OpenFile, OpenFileId, OpenFileTable};
use crate::memory;
use crate::memory::user_buffer::UserBuffer;
use crate::net::sockets;
use crate::sync::SpinLock;
use crate::task::{Interrupted, WaitQueue};
use abi::Error;
use abi::limits::PIPE_BYTES;
use marrowfs::NodeId;

static FILES: SpinLock<OpenFileTable> = SpinLock::new(OpenFileTable::EMPTY);
static PIPES: SpinLock<PipeTable> = SpinLock::new(PipeTable::EMPTY);
/// For each pipe, the threads that wait for the other end to do something.
static PIPE_WAITERS: [WaitQueue; pipe::CAPACITY] = [const { WaitQueue::new() }; pipe::CAPACITY];

/// Adds a reference, which a later [`release`] must drop.
pub fn retain(descriptor: Descriptor) {
    match descriptor {
        Descriptor::File(id) => FILES.lock().retain(id),
        Descriptor::Terminal => {}
        Descriptor::PipeReader(id) => PIPES.lock().retain(id, End::Reader),
        Descriptor::PipeWriter(id) => PIPES.lock().retain(id, End::Writer),
        Descriptor::Socket(socket) => sockets::retain(socket),
    }
}

/// Drops a reference, and what it leads to if that was the last one.
pub fn release(descriptor: Descriptor) {
    match descriptor {
        Descriptor::File(id) => FILES.lock().release(id),
        Descriptor::Terminal => {}
        Descriptor::PipeReader(id) => release_pipe(id, End::Reader),
        Descriptor::PipeWriter(id) => release_pipe(id, End::Writer),
        Descriptor::Socket(socket) => sockets::release(socket),
    }
}

fn release_pipe(id: PipeId, end: End) {
    let buffer = PIPES.lock().release(id, end);
    // The heap's lock isn't needed while the table is locked.
    drop(buffer);
    PIPE_WAITERS[id.index()].wake_all();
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
    PIPE_WAITERS[id.index()].wake_all();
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
                PIPE_WAITERS[id.index()].wake_all();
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
