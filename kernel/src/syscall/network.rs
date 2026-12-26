//! The calls for the network. The descriptor is checked first, then the other arguments, then the
//! buffers.

use super::files::descriptor;
use super::{CallResult, NO_LIMIT, read_bytes};
use crate::descriptors::{self, Descriptor};
use crate::memory::user_buffer::{UserBuffer, copy_from_user};
use crate::net::sockets::{self, Socket};
use crate::{net, process};
use abi::limits::{DATAGRAM_BYTES, HOST_NAME_BYTES, RESOLVED_ADDRESSES, TRANSFER_BYTES};
use abi::{
    Address, DatagramKind, Error, RawNetworkConfiguration, RawNetworkStatus, RawSocketAddresses,
    SYSTEM_USER, SocketAddress,
};
use core::time::Duration;
use netstack::{ConnectionId, DatagramId};

fn timeout(nanoseconds: u64) -> Option<Duration> {
    (nanoseconds != NO_LIMIT).then_some(Duration::from_nanos(nanoseconds))
}

fn socket_address(bits: u64) -> Result<SocketAddress, Error> {
    SocketAddress::from_bits(bits).ok_or(Error::InvalidArgument)
}

fn socket(number: u64) -> Result<Socket, Error> {
    match descriptor(number)? {
        Descriptor::Socket(socket) => Ok(socket),
        _ => Err(Error::BadDescriptor),
    }
}

fn connection(number: u64) -> Result<ConnectionId, Error> {
    match socket(number)? {
        Socket::Connection(id) => Ok(id),
        _ => Err(Error::BadDescriptor),
    }
}

fn datagram(number: u64) -> Result<DatagramId, Error> {
    match socket(number)? {
        Socket::Datagram(id) => Ok(id),
        _ => Err(Error::BadDescriptor),
    }
}

/// Gives the process a descriptor from `make`, which runs only if there is room.
fn with_room(make: impl FnOnce() -> Result<Descriptor, Error>) -> CallResult {
    if !process::with_descriptors(|open| open.has_room_for(1)) {
        return Err(Error::LimitReached);
    }
    let made = make()?;
    process::with_descriptors(|open| open.insert(made))
        .map(u64::from)
        .inspect_err(|_| descriptors::release(made))
}

pub fn connect(peer: u64, nanoseconds: u64) -> CallResult {
    let peer = socket_address(peer)?;
    with_room(|| sockets::connect(peer, timeout(nanoseconds)))
}

pub fn listen(local: u64, backlog: u64) -> CallResult {
    let local = socket_address(local)?;
    with_room(|| sockets::listen(local, backlog))
}

pub fn accept(number: u64, peer: u64) -> CallResult {
    let Socket::Listener(id) = socket(number)? else { return Err(Error::BadDescriptor) };
    let peer = UserBuffer::writable(peer, SocketAddress::BYTES)?;
    with_room(|| sockets::accept(id, &peer))
}

pub fn open_datagram(kind: u64, local: u64) -> CallResult {
    let kind = DatagramKind::from_number(kind).ok_or(Error::InvalidArgument)?;
    let local = socket_address(local)?;
    with_room(|| sockets::open_datagram(kind, local))
}

pub fn send_to(number: u64, address: u64, byte_length: u64, peer: u64) -> CallResult {
    let id = datagram(number)?;
    let peer = socket_address(peer)?;
    if byte_length > DATAGRAM_BYTES as u64 {
        return Err(Error::TooLong);
    }
    let buffer = UserBuffer::readable(address, byte_length as usize)?;
    sockets::send_to(id, peer, &buffer).map(|()| byte_length)
}

pub fn receive_from(number: u64, address: u64, byte_length: u64, sender: u64) -> CallResult {
    let id = datagram(number)?;
    let byte_length = byte_length.min(TRANSFER_BYTES as u64) as usize;
    let buffer = UserBuffer::writable(address, byte_length)?;
    let sender = UserBuffer::writable(sender, SocketAddress::BYTES)?;
    sockets::receive_from(id, &buffer, &sender).map(|count| count as u64)
}

pub fn shut_down(number: u64) -> CallResult {
    sockets::shut_down(connection(number)?).map(|()| 0)
}

pub fn set_timeout(number: u64, nanoseconds: u64) -> CallResult {
    sockets::set_timeout(socket(number)?, timeout(nanoseconds));
    Ok(0)
}

pub fn socket_addresses(number: u64, address: u64) -> CallResult {
    let socket = socket(number)?;
    let buffer = UserBuffer::writable(address, size_of::<RawSocketAddresses>())?;
    buffer.write(&sockets::addresses(socket).to_bytes())?;
    Ok(0)
}

pub fn resolve(name: u64, name_length: u64, addresses: u64, nanoseconds: u64) -> CallResult {
    let mut storage = [0; HOST_NAME_BYTES];
    let name = read_bytes(name, name_length, &mut storage)?;
    let name = str::from_utf8(name).map_err(|_| Error::InvalidArgument)?;
    let buffer = UserBuffer::writable(addresses, size_of::<[Address; RESOLVED_ADDRESSES]>())?;
    let found = sockets::resolve(name, timeout(nanoseconds))?;
    let bytes = found.as_slice().as_flattened();
    buffer.start(bytes.len()).write(bytes)?;
    Ok(found.as_slice().len() as u64)
}

pub fn status(address: u64) -> CallResult {
    let buffer = UserBuffer::writable(address, size_of::<RawNetworkStatus>())?;
    buffer.write(&net::status().to_bytes())?;
    Ok(0)
}

pub fn configure(address: u64) -> CallResult {
    if process::current_user() != SYSTEM_USER {
        return Err(Error::NotPermitted);
    }
    let mut bytes = [0; size_of::<RawNetworkConfiguration>()];
    copy_from_user(address, &mut bytes)?;
    net::configure(&RawNetworkConfiguration::from_bytes(&bytes)).map(|()| 0)
}
