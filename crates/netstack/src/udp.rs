//! Datagrams of UDP (RFC 768).

use abi::{Address, SocketAddress};

use crate::checksum::Checksum;
use crate::ipv4;
use crate::wire::read_u16;

pub(crate) const HEADER_BYTES: usize = 8;

pub(crate) struct Datagram<'a> {
    pub source_port: u16,
    pub destination_port: u16,
    pub payload: &'a [u8],
}

/// `None` if the datagram is malformed.
pub(crate) fn parse(bytes: &[u8], source: Address, destination: Address) -> Option<Datagram<'_>> {
    let length = usize::from(read_u16(bytes, 4)?);
    let bytes = bytes.get(..length)?;
    let has_checksum = read_u16(bytes, 6)? != 0;
    let sum = Checksum::of_addresses(source, destination, ipv4::UDP, length).add(bytes);
    if has_checksum && sum.finish() != 0 {
        return None;
    }
    Some(Datagram {
        source_port: read_u16(bytes, 0)?,
        destination_port: read_u16(bytes, 2)?,
        payload: bytes.get(HEADER_BYTES..)?,
    })
}

/// `payload` is at most what a packet has room for.
pub(crate) fn header(
    source: SocketAddress,
    destination: SocketAddress,
    payload: &[u8],
) -> [u8; HEADER_BYTES] {
    let length = HEADER_BYTES + payload.len();
    let mut bytes = [0; HEADER_BYTES];
    bytes[..2].copy_from_slice(&source.port.to_be_bytes());
    bytes[2..4].copy_from_slice(&destination.port.to_be_bytes());
    bytes[4..6].copy_from_slice(&(length as u16).to_be_bytes());
    let sum = Checksum::of_addresses(source.address, destination.address, ipv4::UDP, length);
    let checksum = match sum.add(&bytes).add(payload).finish() {
        // A zero would say that there is no checksum. Both values stand for the same number.
        0 => u16::MAX,
        checksum => checksum,
    };
    bytes[6..].copy_from_slice(&checksum.to_be_bytes());
    bytes
}
