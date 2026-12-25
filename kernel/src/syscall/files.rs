//! The calls for files. What a program gave is checked completely before anything has an effect.

use super::{CallResult, read_bytes, started};
use crate::fs::open_files::OpenFile;
use crate::fs::path::Path;
use crate::memory::user_buffer::UserBuffer;
use crate::process::table::Parent;
use crate::{fs, process};
use abi::limits::{PATH_BYTES, TRANSFER_BYTES};
use abi::{Error, FileKind, OpenFlags, Origin, RawDirectoryEntry, RawFileStatus};
use marrowfs::{Kind, Status};

fn read_path(address: u64, byte_length: u64, storage: &mut [u8]) -> Result<Path<'_>, Error> {
    Path::parse(read_bytes(address, byte_length, storage)?)
}

fn open_file(descriptor: u64) -> Result<OpenFile, Error> {
    process::with_open_files(|files| files.get(descriptor))
}

/// The descriptor is taken while the filesystem is locked, so nobody can remove the file before it
/// counts as open.
pub fn open(path: u64, path_length: u64, flags: u64) -> CallResult {
    let mut storage = [0; PATH_BYTES];
    let path = read_path(path, path_length, &mut storage)?;
    let flags = OpenFlags::from_bits(flags).ok_or(Error::InvalidArgument)?;
    fs::with_root(|root| {
        if !process::with_open_files(|files| files.has_room()) {
            return Err(Error::LimitReached);
        }
        let file = root.open(path, flags)?;
        process::with_open_files(|files| files.insert(file))
    })
}

pub fn close(descriptor: u64) -> CallResult {
    process::with_open_files(|files| files.close(descriptor)).map(|()| 0)
}

/// How much of a buffer a call uses.
fn transfer_length(byte_length: u64) -> usize {
    byte_length.min(TRANSFER_BYTES as u64) as usize
}

pub fn read(descriptor: u64, address: u64, byte_length: u64) -> CallResult {
    let file = open_file(descriptor)?.for_reading()?;
    let byte_length = transfer_length(byte_length);
    let buffer = UserBuffer::writable(address, byte_length)?;
    if byte_length == 0 {
        return Ok(0);
    }
    let count = fs::with_root(|root| {
        let bytes = root.read(&file, byte_length)?;
        buffer.start(bytes.len()).write(bytes)?;
        Ok(bytes.len() as u64)
    })?;
    process::with_open_files(|files| files.set_position(descriptor, file.position + count))?;
    Ok(count)
}

pub fn write(descriptor: u64, address: u64, byte_length: u64) -> CallResult {
    let file = open_file(descriptor)?.for_writing()?;
    let byte_length = transfer_length(byte_length);
    let buffer = UserBuffer::readable(address, byte_length)?;
    if byte_length == 0 {
        return Ok(0);
    }
    let position = fs::with_root(|root| {
        buffer.read(root.transfer_buffer(byte_length))?;
        root.write(&file, byte_length)
    })?;
    process::with_open_files(|files| files.set_position(descriptor, position))?;
    Ok(byte_length as u64)
}

pub fn seek(descriptor: u64, offset: u64, origin: u64) -> CallResult {
    let file = open_file(descriptor)?;
    let origin = Origin::from_number(origin).ok_or(Error::InvalidArgument)?;
    let size = match origin {
        Origin::End => fs::with_root(|root| root.status_of(file.node))?.size,
        Origin::Start | Origin::Current => 0,
    };
    let position = file.seek(offset as i64, origin, size)?;
    process::with_open_files(|files| files.set_position(descriptor, position))?;
    Ok(position)
}

pub fn status(path: u64, path_length: u64, address: u64) -> CallResult {
    let mut storage = [0; PATH_BYTES];
    let path = read_path(path, path_length, &mut storage)?;
    let buffer = UserBuffer::writable(address, size_of::<RawFileStatus>())?;
    write_status(&buffer, fs::with_root(|root| root.status(path))?)
}

pub fn status_of_open(descriptor: u64, address: u64) -> CallResult {
    let file = open_file(descriptor)?;
    let buffer = UserBuffer::writable(address, size_of::<RawFileStatus>())?;
    write_status(&buffer, fs::with_root(|root| root.status_of(file.node))?)
}

fn write_status(buffer: &UserBuffer, status: Status) -> CallResult {
    let Status { node, kind, size } = status;
    let raw = RawFileStatus { kind: file_kind(kind) as u64, size, node: node.number() };
    buffer.write(&raw.to_bytes())?;
    Ok(0)
}

fn file_kind(kind: Kind) -> FileKind {
    match kind {
        Kind::File => FileKind::File,
        Kind::Directory => FileKind::Directory,
    }
}

pub fn read_directory(descriptor: u64, address: u64) -> CallResult {
    let directory = open_file(descriptor)?.for_listing()?;
    let buffer = UserBuffer::writable(address, size_of::<RawDirectoryEntry>())?;
    let Some((entry, position)) = fs::with_root(|root| root.read_directory(&directory))? else {
        return Ok(0);
    };
    let kind = file_kind(entry.kind);
    // The volume checks the length of every name that it reads.
    let raw = RawDirectoryEntry::new(kind, entry.node.number(), entry.name());
    buffer.write(&raw.ok_or(Error::Corrupted)?.to_bytes())?;
    process::with_open_files(|files| files.set_position(descriptor, position))?;
    Ok(1)
}

pub fn make_directory(path: u64, path_length: u64) -> CallResult {
    let mut storage = [0; PATH_BYTES];
    let path = read_path(path, path_length, &mut storage)?;
    fs::with_root(|root| root.make_directory(path)).map(|()| 0)
}

pub fn remove(path: u64, path_length: u64) -> CallResult {
    let mut storage = [0; PATH_BYTES];
    let path = read_path(path, path_length, &mut storage)?;
    fs::with_root(|root| root.remove(path, process::is_open)).map(|()| 0)
}

pub fn rename(old: u64, old_length: u64, new: u64, new_length: u64) -> CallResult {
    let mut storage = [[0; PATH_BYTES]; 2];
    let [old_storage, new_storage] = &mut storage;
    let old = read_path(old, old_length, old_storage)?;
    let new = read_path(new, new_length, new_storage)?;
    fs::with_root(|root| root.rename(old, new, process::is_open)).map(|()| 0)
}

pub fn sync() -> CallResult {
    fs::with_root(|root| root.sync()).map(|()| 0)
}

pub fn spawn_file(path: u64, path_length: u64, argument: u64) -> CallResult {
    let mut storage = [0; PATH_BYTES];
    let path = read_path(path, path_length, &mut storage)?;
    started(process::spawn_file(Parent::Process(process::current()), path, argument))
}
