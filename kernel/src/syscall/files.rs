//! The calls for files, terminals, pipes and what works alike on connections. What a program gave is checked completely before anything has an effect.

use super::{CallResult, read_bytes};
use crate::descriptors::{self, Descriptor};
use crate::fs::open_files::OpenFileId;
use crate::fs::path::Path;
use crate::memory::shared_memory;
use crate::memory::user_buffer::UserBuffer;
use crate::net::sockets::{self, Socket};
use crate::terminal::state::ReadKind;
use crate::{fs, process, terminal};
use abi::layout::PAGE_SIZE;
use abi::limits::{PATH_BYTES, TRANSFER_BYTES};
use abi::{
    Error, FileKind, LAST_USER, Mode, OpenFlags, Origin, RawDirectoryEntry, RawFileStatus, RawPipe,
    SAME_MODE, SAME_USER,
};
use marrowfs::{Kind, Status};

pub fn read_path(address: u64, byte_length: u64, storage: &mut [u8]) -> Result<Path<'_>, Error> {
    Path::parse(read_bytes(address, byte_length, storage)?)
}

pub fn descriptor(number: u64) -> Result<Descriptor, Error> {
    process::with_descriptors(|descriptors| descriptors.get(number))
}

/// The descriptor is taken while the filesystem is locked, so nobody can remove the file before it
/// counts as open.
pub fn open(path: u64, path_length: u64, flags: u64) -> CallResult {
    let user = process::current_user();
    let mut storage = [0; PATH_BYTES];
    let path = read_path(path, path_length, &mut storage)?;
    let flags = OpenFlags::from_bits(flags).ok_or(Error::InvalidArgument)?;
    fs::with_root(|root| {
        if !process::with_descriptors(|descriptors| descriptors.has_room_for(1)) {
            return Err(Error::LimitReached);
        }
        let file = descriptors::add_file(root.open(user, path, flags)?)?;
        process::with_descriptors(|descriptors| descriptors.insert(file)).map(u64::from)
    })
}

pub fn close(number: u64) -> CallResult {
    let descriptor = process::with_descriptors(|descriptors| descriptors.take(number))?;
    descriptors::release(descriptor);
    Ok(0)
}

pub fn pipe(address: u64) -> CallResult {
    let buffer = UserBuffer::writable(address, size_of::<RawPipe>())?;
    if !process::with_descriptors(|descriptors| descriptors.has_room_for(2)) {
        return Err(Error::LimitReached);
    }
    let [reader, writer] = descriptors::add_pipe(process::has_reserve())?;
    let pipe = process::with_descriptors(|descriptors| {
        Ok(RawPipe { reader: descriptors.insert(reader)?, writer: descriptors.insert(writer)? })
    })?;
    buffer.write(&pipe.to_bytes())?;
    Ok(0)
}

/// How much of a buffer a call uses.
fn transfer_length(byte_length: u64) -> usize {
    byte_length.min(TRANSFER_BYTES as u64) as usize
}

pub fn read(number: u64, address: u64, byte_length: u64) -> CallResult {
    let descriptor = descriptor(number)?;
    let buffer = || UserBuffer::writable(address, transfer_length(byte_length));
    match descriptor {
        Descriptor::File(id) => read_file(id, buffer),
        Descriptor::Terminal(id) => {
            terminal::read(id, &buffer()?, ReadKind::Line).map(|count| count as u64)
        }
        Descriptor::TerminalWindow(id) => {
            terminal::read_output(id, &buffer()?).map(|count| count as u64)
        }
        Descriptor::PipeReader(id) => {
            descriptors::read_pipe(id, &buffer()?).map(|count| count as u64)
        }
        Descriptor::Socket(Socket::Connection(id)) => {
            sockets::read(id, &buffer()?).map(|count| count as u64)
        }
        Descriptor::PipeWriter(_)
        | Descriptor::Socket(_)
        | Descriptor::Channel(_)
        | Descriptor::SharedMemory(_)
        | Descriptor::Display => Err(Error::BadDescriptor),
    }
}

/// For the calls that only a terminal knows.
pub fn read_line(number: u64, address: u64, byte_length: u64, kind: ReadKind) -> CallResult {
    let Descriptor::Terminal(id) = descriptor(number)? else { return Err(Error::NotTerminal) };
    let buffer = UserBuffer::writable(address, transfer_length(byte_length))?;
    terminal::read(id, &buffer, kind).map(|count| count as u64)
}

/// The position is used and moved while the filesystem is locked, because other processes can share
/// it.
fn read_file(id: OpenFileId, buffer: impl FnOnce() -> Result<UserBuffer, Error>) -> CallResult {
    descriptors::file(id).for_reading()?;
    let buffer = buffer()?;
    if buffer.is_empty() {
        return Ok(0);
    }
    fs::with_root(|root| {
        let file = descriptors::file(id);
        let bytes = root.read(&file, buffer.len())?;
        buffer.start(bytes.len()).write(bytes)?;
        let count = bytes.len() as u64;
        descriptors::set_position(id, file.position + count);
        Ok(count)
    })
}

pub fn write(number: u64, address: u64, byte_length: u64) -> CallResult {
    let descriptor = descriptor(number)?;
    let buffer = || UserBuffer::readable(address, transfer_length(byte_length));
    match descriptor {
        Descriptor::File(id) => write_file(id, buffer),
        Descriptor::Terminal(id) => terminal::write(id, &buffer()?).map(|count| count as u64),
        Descriptor::TerminalWindow(id) => {
            terminal::write_keys(id, &buffer()?).map(|count| count as u64)
        }
        Descriptor::PipeWriter(id) => {
            descriptors::write_pipe(id, &buffer()?).map(|count| count as u64)
        }
        Descriptor::Socket(Socket::Connection(id)) => {
            sockets::write(id, &buffer()?).map(|count| count as u64)
        }
        Descriptor::PipeReader(_)
        | Descriptor::Socket(_)
        | Descriptor::Channel(_)
        | Descriptor::SharedMemory(_)
        | Descriptor::Display => Err(Error::BadDescriptor),
    }
}

/// As [`read_file`].
fn write_file(id: OpenFileId, buffer: impl FnOnce() -> Result<UserBuffer, Error>) -> CallResult {
    descriptors::file(id).for_writing()?;
    let buffer = buffer()?;
    if buffer.is_empty() {
        return Ok(0);
    }
    fs::with_root(|root| {
        buffer.read(root.transfer_buffer(buffer.len()))?;
        let position = root.write(&descriptors::file(id), buffer.len())?;
        descriptors::set_position(id, position);
        Ok(buffer.len() as u64)
    })
}

pub fn seek(number: u64, offset: u64, origin: u64) -> CallResult {
    let Descriptor::File(id) = descriptor(number)? else { return Err(Error::NotSeekable) };
    let origin = Origin::from_number(origin).ok_or(Error::InvalidArgument)?;
    fs::with_root(|root| {
        let file = descriptors::file(id);
        let size = match origin {
            Origin::End => root.status_of(file.node)?.size,
            Origin::Start | Origin::Current => 0,
        };
        let position = file.seek(offset as i64, origin, size)?;
        descriptors::set_position(id, position);
        Ok(position)
    })
}

pub fn status(path: u64, path_length: u64, address: u64) -> CallResult {
    let user = process::current_user();
    let mut storage = [0; PATH_BYTES];
    let path = read_path(path, path_length, &mut storage)?;
    let buffer = UserBuffer::writable(address, size_of::<RawFileStatus>())?;
    write_status(&buffer, fs::with_root(|root| root.status(user, path))?)
}

pub fn status_of_open(number: u64, address: u64) -> CallResult {
    let descriptor = descriptor(number)?;
    let buffer = UserBuffer::writable(address, size_of::<RawFileStatus>())?;
    let mut size = 0;
    let kind = match descriptor {
        Descriptor::File(id) => {
            let node = descriptors::file(id).node;
            return write_status(&buffer, fs::with_root(|root| root.status_of(node))?);
        }
        Descriptor::Terminal(_) => FileKind::Terminal,
        Descriptor::TerminalWindow(_) => FileKind::TerminalWindow,
        Descriptor::PipeReader(_) | Descriptor::PipeWriter(_) => FileKind::Pipe,
        Descriptor::Socket(_) => FileKind::Socket,
        Descriptor::Channel(_) => FileKind::Channel,
        Descriptor::SharedMemory(id) => {
            size = shared_memory::frames(id).pages() * PAGE_SIZE;
            FileKind::SharedMemory
        }
        Descriptor::Display => FileKind::Display,
    };
    buffer
        .write(&RawFileStatus { kind: kind as u64, size, ..RawFileStatus::default() }.to_bytes())?;
    Ok(0)
}

fn write_status(buffer: &UserBuffer, status: Status) -> CallResult {
    let Status { node, kind, size, attributes } = status;
    let raw = RawFileStatus {
        kind: file_kind(kind) as u64,
        size,
        node: node.number(),
        owner: attributes.owner,
        mode: attributes.mode.into(),
    };
    buffer.write(&raw.to_bytes())?;
    Ok(0)
}

fn file_kind(kind: Kind) -> FileKind {
    match kind {
        Kind::File => FileKind::File,
        Kind::Directory => FileKind::Directory,
    }
}

pub fn read_directory(number: u64, address: u64) -> CallResult {
    let Descriptor::File(id) = descriptor(number)? else { return Err(Error::NotDirectory) };
    descriptors::file(id).for_listing()?;
    let buffer = UserBuffer::writable(address, size_of::<RawDirectoryEntry>())?;
    fs::with_root(|root| {
        let Some((entry, position)) = root.read_directory(&descriptors::file(id))? else {
            return Ok(0);
        };
        let kind = file_kind(entry.kind);
        // The volume checks the length of every name that it reads.
        let raw = RawDirectoryEntry::new(kind, entry.node.number(), entry.name());
        buffer.write(&raw.ok_or(Error::Corrupted)?.to_bytes())?;
        descriptors::set_position(id, position);
        Ok(1)
    })
}

pub fn make_directory(path: u64, path_length: u64) -> CallResult {
    let user = process::current_user();
    let mut storage = [0; PATH_BYTES];
    let path = read_path(path, path_length, &mut storage)?;
    fs::with_root(|root| root.make_directory(user, path)).map(|()| 0)
}

pub fn remove(path: u64, path_length: u64) -> CallResult {
    let user = process::current_user();
    let mut storage = [0; PATH_BYTES];
    let path = read_path(path, path_length, &mut storage)?;
    fs::with_root(|root| root.remove(user, path, descriptors::is_open)).map(|()| 0)
}

pub fn rename(old: u64, old_length: u64, new: u64, new_length: u64) -> CallResult {
    let user = process::current_user();
    let mut storage = [[0; PATH_BYTES]; 2];
    let [old_storage, new_storage] = &mut storage;
    let old = read_path(old, old_length, old_storage)?;
    let new = read_path(new, new_length, new_storage)?;
    fs::with_root(|root| root.rename(user, old, new, descriptors::is_open)).map(|()| 0)
}

pub fn set_access(path: u64, path_length: u64, owner: u64, mode: u64) -> CallResult {
    let mut storage = [0; PATH_BYTES];
    let path = read_path(path, path_length, &mut storage)?;
    let owner = u32::try_from(owner).map_err(|_| Error::InvalidArgument)?;
    let owner = (owner != SAME_USER).then_some(owner);
    if owner.is_some_and(|owner| owner > LAST_USER) {
        return Err(Error::InvalidArgument);
    }
    let mode = match u32::try_from(mode).map_err(|_| Error::InvalidArgument)? {
        SAME_MODE => None,
        bits => Some(Mode::from_bits(bits).ok_or(Error::InvalidArgument)?),
    };
    let user = process::current_user();
    fs::with_root(|root| root.set_access(user, path, owner, mode)).map(|()| 0)
}

pub fn sync() -> CallResult {
    fs::with_root(|root| root.sync()).map(|()| 0)
}
