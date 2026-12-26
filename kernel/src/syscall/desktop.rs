//! The calls for the screen, input, channels, shared memory and terminals.

use super::files::descriptor;
use super::{CallResult, NO_LIMIT, read_bytes};
use crate::descriptors::{self, Descriptor, display, poll};
use crate::drivers::input;
use crate::memory::objects::Maker;
use crate::memory::shared_memory;
use crate::memory::user_buffer::UserBuffer;
use crate::process::table::Identity;
use crate::task::{self, Interrupted};
use crate::terminal::{self, TerminalId};
use crate::{process, random_numbers};
use abi::limits::{
    INPUT_EVENTS, MESSAGE_BYTES, POLL_ENTRIES, RANDOM_BYTES, RECTANGLES, TERMINAL_COLUMNS,
    TERMINAL_ROWS,
};
use abi::{
    Error, RawDisplay, RawInputEvent, RawPair, RawPollEntry, RawRectangle, Readiness, SYSTEM_USER,
};
use core::time::Duration;

/// Stands for no shared memory in a message.
const NOTHING_ATTACHED: u64 = u32::MAX as u64;

/// Everything is checked before the wait begins.
pub fn poll(address: u64, count: u64, nanoseconds: u64) -> CallResult {
    const ENTRY_BYTES: usize = size_of::<RawPollEntry>();
    let mut storage = [0; POLL_ENTRIES * ENTRY_BYTES];
    let byte_length = count.saturating_mul(ENTRY_BYTES as u64);
    let bytes = read_bytes(address, byte_length, &mut storage)?;
    let buffer = UserBuffer::writable(address, bytes.len())?;
    let count = bytes.len() / ENTRY_BYTES;
    let mut entries =
        [(Descriptor::Display, Readiness::NONE, RawPollEntry::default()); POLL_ENTRIES];
    for (entry, bytes) in entries.iter_mut().zip(bytes.as_chunks().0) {
        let raw = RawPollEntry::from_bytes(*bytes);
        let wanted = Readiness::from_bits(raw.wanted).ok_or(Error::InvalidArgument)?;
        *entry = (descriptor(raw.descriptor.into())?, wanted, raw);
    }
    let entries = &mut entries[..count];
    if entries.iter().any(|(descriptor, ..)| !poll::is_pollable(*descriptor)) {
        return Err(Error::BadDescriptor);
    }
    let mut ready_count = 0;
    let timeout = (nanoseconds != NO_LIMIT).then_some(Duration::from_nanos(nanoseconds));
    task::poll(timeout, || {
        ready_count = 0;
        for (descriptor, wanted, raw) in &mut *entries {
            let ready = poll::readiness(*descriptor).bits();
            raw.ready = ready & (wanted.bits() | Readiness::CLOSED.bits());
            ready_count += u64::from(raw.ready != 0);
        }
        ready_count > 0
    })
    .map_err(|Interrupted| Error::Interrupted)?;
    for (index, (.., raw)) in entries.iter().enumerate() {
        buffer.part(index * ENTRY_BYTES, ENTRY_BYTES).write(&raw.to_bytes())?;
    }
    Ok(ready_count)
}

/// Gives the program two new descriptors, with the references that come with them.
fn insert_pair(pair: [Descriptor; 2], buffer: &UserBuffer) -> CallResult {
    let pair = process::with_descriptors(|open| {
        Ok(RawPair { first: open.insert(pair[0])?, second: open.insert(pair[1])? })
    })?;
    buffer.write(&pair.to_bytes())?;
    Ok(0)
}

fn check_room(count: usize) -> Result<(), Error> {
    let has_room = process::with_descriptors(|open| open.has_room_for(count));
    if has_room { Ok(()) } else { Err(Error::LimitReached) }
}

pub fn create_channel(address: u64) -> CallResult {
    let buffer = UserBuffer::writable(address, size_of::<RawPair>())?;
    check_room(2)?;
    insert_pair(descriptors::add_channel()?, &buffer)
}

pub fn send(number: u64, message: u64, byte_length: u64, attached: u64) -> CallResult {
    let Descriptor::Channel(end) = descriptor(number)? else { return Err(Error::BadDescriptor) };
    let attached = match attached {
        NOTHING_ATTACHED => None,
        number => match descriptor(number)? {
            Descriptor::SharedMemory(object) => Some(object),
            _ => return Err(Error::BadDescriptor),
        },
    };
    let mut storage = [0; MESSAGE_BYTES];
    let message = read_bytes(message, byte_length, &mut storage)?;
    if message.is_empty() {
        return Err(Error::InvalidArgument);
    }
    descriptors::send(end, message, attached).map(|()| 0)
}

pub fn receive(number: u64, address: u64, attached: u64) -> CallResult {
    let Descriptor::Channel(end) = descriptor(number)? else { return Err(Error::BadDescriptor) };
    let buffer = UserBuffer::writable(address, MESSAGE_BYTES)?;
    let attached_buffer = UserBuffer::writable(attached, size_of::<u32>())?;
    let has_room = check_room(1).is_ok();
    let (length, attached) = descriptors::receive(end, &buffer, has_room)?;
    let number = match attached {
        Some(object) => {
            process::with_descriptors(|open| open.insert(Descriptor::SharedMemory(object)))?
        }
        None => u32::MAX,
    };
    attached_buffer.write(&number.to_le_bytes())?;
    Ok(length as u64)
}

pub fn create_shared_memory(byte_length: u64) -> CallResult {
    check_room(1)?;
    let Identity { charged_to, .. } = process::current_identity();
    let maker = Maker { process: process::current().get(), user: charged_to };
    let object = shared_memory::create(maker, byte_length)?;
    process::with_descriptors(|open| open.insert(Descriptor::SharedMemory(object))).map(u64::from)
}

pub fn map_shared_memory(number: u64, is_writable: u64) -> CallResult {
    let Descriptor::SharedMemory(object) = descriptor(number)? else {
        return Err(Error::BadDescriptor);
    };
    let is_writable = match is_writable {
        0 => false,
        1 => true,
        _ => return Err(Error::InvalidArgument),
    };
    process::with_current_space(|space| space.map_shared(object, is_writable))
}

pub fn unmap_shared_memory(address: u64) -> CallResult {
    process::with_current_space(|space| space.unmap_shared(address)).map(|()| 0)
}

pub fn open_display(address: u64) -> CallResult {
    if process::current_user() != SYSTEM_USER {
        return Err(Error::NotPermitted);
    }
    let buffer = UserBuffer::writable(address, size_of::<RawDisplay>())?;
    check_room(1)?;
    let size = display::open()?;
    let number = process::with_descriptors(|open| open.insert(Descriptor::Display))?;
    buffer.write(&size.to_bytes())?;
    Ok(number.into())
}

fn check_display(number: u64) -> Result<(), Error> {
    match descriptor(number)? {
        Descriptor::Display => Ok(()),
        _ => Err(Error::BadDescriptor),
    }
}

pub fn present(number: u64, object: u64, rectangles: u64, count: u64) -> CallResult {
    const RECTANGLE_BYTES: usize = size_of::<RawRectangle>();
    check_display(number)?;
    let Descriptor::SharedMemory(object) = descriptor(object)? else {
        return Err(Error::BadDescriptor);
    };
    let mut storage = [0; RECTANGLES * RECTANGLE_BYTES];
    let byte_length = count.saturating_mul(RECTANGLE_BYTES as u64);
    let bytes = read_bytes(rectangles, byte_length, &mut storage)?;
    let mut parsed = [RawRectangle::default(); RECTANGLES];
    for (rectangle, bytes) in parsed.iter_mut().zip(bytes.as_chunks().0) {
        *rectangle = RawRectangle::from_bytes(*bytes);
    }
    display::present(object, &parsed[..bytes.len() / RECTANGLE_BYTES]).map(|()| 0)
}

pub fn read_input(number: u64, address: u64, count: u64) -> CallResult {
    const EVENT_BYTES: usize = size_of::<RawInputEvent>();
    check_display(number)?;
    let count = count.min(INPUT_EVENTS as u64) as usize;
    let buffer = UserBuffer::writable(address, count * EVENT_BYTES)?;
    for index in 0..count {
        let Some(event) = input::pop_event() else { return Ok(index as u64) };
        buffer.part(index * EVENT_BYTES, EVENT_BYTES).write(&event.to_bytes())?;
    }
    Ok(count as u64)
}

/// Returns the columns, which are all that a terminal needs to know.
fn terminal_size(columns: u64, rows: u64) -> Result<usize, Error> {
    if !TERMINAL_COLUMNS.contains(&columns) || !TERMINAL_ROWS.contains(&rows) {
        return Err(Error::InvalidArgument);
    }
    Ok(columns as usize)
}

pub fn create_terminal(columns: u64, rows: u64, address: u64) -> CallResult {
    let columns = terminal_size(columns, rows)?;
    let buffer = UserBuffer::writable(address, size_of::<RawPair>())?;
    check_room(2)?;
    let id: TerminalId = terminal::create(columns)?;
    insert_pair([Descriptor::TerminalWindow(id), Descriptor::Terminal(id)], &buffer)
}

pub fn resize_terminal(number: u64, columns: u64, rows: u64) -> CallResult {
    let Descriptor::TerminalWindow(id) = descriptor(number)? else {
        return Err(Error::BadDescriptor);
    };
    terminal::resize(id, terminal_size(columns, rows)?);
    Ok(0)
}

pub fn random(address: u64, byte_length: u64) -> CallResult {
    let byte_length = usize::try_from(byte_length).map_err(|_| Error::TooLong)?;
    let mut storage = [0; RANDOM_BYTES];
    let bytes = storage.get_mut(..byte_length).ok_or(Error::TooLong)?;
    let buffer = UserBuffer::writable(address, bytes.len())?;
    random_numbers::fill(bytes);
    let result = buffer.write(bytes);
    core::hint::black_box(bytes).fill(0);
    result.map(|()| 0)
}
