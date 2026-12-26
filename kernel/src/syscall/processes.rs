//! The calls for processes.

use super::files::read_path;
use super::{CallResult, read_bytes};
use crate::descriptors::Descriptor;
use crate::memory;
use crate::memory::user_buffer::{UserBuffer, copy_from_user};
use crate::process::table::{Group, Parent, Relations};
use crate::process::{self, Argument, ProcessId, Setup, SpawnError};
use abi::limits::{ARGUMENT_BYTES, NAME_BYTES, PATH_BYTES};
use abi::{Error, RawExitStatus, RawProcessEntry, RawStartRequest, StartFlags};
use alloc::vec::Vec;
use core::time::Duration;

/// A time limit that stands for none.
const NO_LIMIT: u64 = u64::MAX;

fn as_parent() -> Parent {
    Parent::Process(process::current())
}

pub fn spawn(name: u64, name_length: u64, argument: u64) -> CallResult {
    let mut storage = [0; NAME_BYTES];
    let name = read_bytes(name, name_length, &mut storage)?;
    let name = str::from_utf8(name).map_err(|_| Error::NoSuchProgram)?;
    started(process::spawn_embedded(name, &Setup::simple(as_parent(), argument)))
}

pub fn spawn_file(path: u64, path_length: u64, argument: u64) -> CallResult {
    let mut storage = [0; PATH_BYTES];
    let path = read_path(path, path_length, &mut storage)?;
    started(process::spawn_file(path, &Setup::simple(as_parent(), argument)))
}

pub fn start(request: u64) -> CallResult {
    let mut bytes = [0; size_of::<RawStartRequest>()];
    copy_from_user(request, &mut bytes)?;
    let request = RawStartRequest::from_bytes(bytes);
    let mut storage = [0; PATH_BYTES];
    let path = read_path(request.path, request.path_length, &mut storage)?;
    let flags = StartFlags::from_bits(request.flags).ok_or(Error::InvalidArgument)?;
    let descriptors = named_descriptors(request.descriptors)?;
    let takes_foreground = flags.contains(StartFlags::FOREGROUND);
    let caller_has_terminal =
        || process::with_descriptors(|open| open.iter().any(|open| open == Descriptor::Terminal));
    if takes_foreground
        && !descriptors.contains(&Some(Descriptor::Terminal))
        && !caller_has_terminal()
    {
        return Err(Error::NotTerminal);
    }
    let group = match request.group {
        RawStartRequest::SAME_GROUP => Group::OfParent,
        RawStartRequest::NEW_GROUP => Group::New,
        group => Group::OfChild(ProcessId::from_number(group)),
    };
    let block = read_arguments(request.arguments, request.arguments_length)?;
    let relations = Relations { parent: as_parent(), group, takes_foreground, is_init: false };
    let argument = Argument::Block(&block);
    started(process::spawn_file(
        path,
        &Setup { relations, descriptors, argument, before_program: process::do_nothing },
    ))
}

fn named_descriptors(numbers: [u32; 3]) -> Result<[Option<Descriptor>; 3], Error> {
    let mut descriptors = [None; 3];
    for (descriptor, number) in descriptors.iter_mut().zip(numbers) {
        if number != RawStartRequest::NO_DESCRIPTOR {
            *descriptor = Some(process::with_descriptors(|open| open.get(number.into()))?);
        }
    }
    Ok(descriptors)
}

fn read_arguments(address: u64, byte_length: u64) -> Result<Vec<u8>, Error> {
    if byte_length == 0 {
        return Err(Error::InvalidArgument);
    }
    if byte_length > ARGUMENT_BYTES as u64 {
        return Err(Error::TooLong);
    }
    let mut block = memory::allocate_for_program(byte_length as usize).ok_or(Error::OutOfMemory)?;
    copy_from_user(address, &mut block)?;
    Ok(block)
}

/// What the parent gets after a start.
fn started(child: Result<ProcessId, SpawnError>) -> CallResult {
    let child = child.map_err(|error| match error {
        SpawnError::NoSuchProgram => Error::NoSuchProgram,
        SpawnError::File(error) => error,
        SpawnError::Executable(_) => Error::BadExecutable,
        SpawnError::TooManyPages | SpawnError::LimitReached => Error::LimitReached,
        SpawnError::OutOfMemory => Error::OutOfMemory,
        SpawnError::NotPermitted => Error::NotPermitted,
        SpawnError::ParentEnds | SpawnError::GroupInterrupted => Error::Interrupted,
    })?;
    Ok(child.get())
}

/// Gives up the child only once the program has its status.
pub fn wait(child: u64, status_address: u64) -> CallResult {
    let buffer = UserBuffer::writable(status_address, size_of::<RawExitStatus>())?;
    let child = ProcessId::from_number(child);
    let status = process::wait_for_end(child)?;
    buffer.write(&RawExitStatus::from(status).to_bytes())?;
    process::release(as_parent(), child);
    Ok(0)
}

/// As [`wait`].
pub fn wait_any(status_address: u64, nanoseconds: u64) -> CallResult {
    let buffer = UserBuffer::writable(status_address, size_of::<RawExitStatus>())?;
    let timeout = (nanoseconds != NO_LIMIT).then_some(Duration::from_nanos(nanoseconds));
    let Some((child, status)) = process::wait_for_any_end(timeout)? else { return Ok(0) };
    buffer.write(&RawExitStatus::from(status).to_bytes())?;
    process::release(as_parent(), child);
    Ok(child.get())
}

pub fn terminate(target: u64) -> CallResult {
    process::terminate(ProcessId::from_number(target)).map(|()| 0)
}

pub fn next_process(id: u64, address: u64) -> CallResult {
    let buffer = UserBuffer::writable(address, size_of::<RawProcessEntry>())?;
    let Some(entry) = process::next_after(id) else { return Ok(0) };
    buffer.write(&entry.to_bytes())?;
    Ok(1)
}
