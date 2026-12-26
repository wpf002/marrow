//! Packets of IPv4 (RFC 791).

use abi::Address;

use crate::checksum::Checksum;
use crate::wire::{BROADCAST, read, read_u16};

pub(crate) const HEADER_BYTES: usize = 20;
pub(crate) const LARGEST_PACKET: usize = 1500;

pub(crate) const ICMP: u8 = 1;
pub(crate) const TCP: u8 = 6;
pub(crate) const UDP: u8 = 17;

const VERSION: u8 = 4;
const TIME_TO_LIVE: u8 = 64;
const MORE_FRAGMENTS: u16 = 0x2000;
const FRAGMENT_OFFSET: u16 = 0x1fff;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Packet<'a> {
    pub source: Address,
    pub destination: Address,
    pub protocol: u8,
    pub payload: &'a [u8],
}

/// `None` for packets that are malformed and for fragments.
pub(crate) fn parse(bytes: &[u8]) -> Option<Packet<'_>> {
    let header_length = header_length(bytes)?;
    let total = usize::from(read_u16(bytes, 2)?);
    let payload = bytes.get(header_length..total)?;
    if Checksum::default().add(bytes.get(..header_length)?).finish() != 0
        || read_u16(bytes, 6)? & (MORE_FRAGMENTS | FRAGMENT_OFFSET) != 0
    {
        return None;
    }
    Some(Packet {
        source: read(bytes, 12)?,
        destination: read(bytes, 16)?,
        protocol: *bytes.get(9)?,
        payload,
    })
}

/// A packet whose end may be missing, as ICMP errors quote it.
pub(crate) fn parse_quoted(bytes: &[u8]) -> Option<Packet<'_>> {
    Some(Packet {
        source: read(bytes, 12)?,
        destination: read(bytes, 16)?,
        protocol: *bytes.get(9)?,
        payload: bytes.get(header_length(bytes)?..)?,
    })
}

/// `None` if the bytes don't begin like a packet.
pub(crate) fn header_length(bytes: &[u8]) -> Option<usize> {
    let first = *bytes.first()?;
    let length = usize::from(first & 0xf) * 4;
    (first >> 4 == VERSION && length >= HEADER_BYTES).then_some(length)
}

/// Where a packet goes from and to, and what it holds.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Header {
    pub source: Address,
    pub destination: Address,
    pub protocol: u8,
    pub identification: u16,
}

/// `payload_length` is at most what [`LARGEST_PACKET`] leaves for it.
pub(crate) fn header(header: Header, payload_length: usize) -> [u8; HEADER_BYTES] {
    let mut bytes = [0; HEADER_BYTES];
    bytes[0] = VERSION << 4 | (HEADER_BYTES / 4) as u8;
    bytes[2..4].copy_from_slice(&((HEADER_BYTES + payload_length) as u16).to_be_bytes());
    bytes[4..6].copy_from_slice(&header.identification.to_be_bytes());
    bytes[8] = TIME_TO_LIVE;
    bytes[9] = header.protocol;
    bytes[12..16].copy_from_slice(&header.source);
    bytes[16..].copy_from_slice(&header.destination);
    let checksum = Checksum::default().add(&bytes).finish();
    bytes[10..12].copy_from_slice(&checksum.to_be_bytes());
    bytes
}

/// The network that the card is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Network {
    pub address: Address,
    /// From 1 to 30.
    pub prefix_length: u32,
}

impl Network {
    fn mask(self) -> u32 {
        u32::MAX.checked_shl(32 - self.prefix_length).unwrap_or(0)
    }

    pub fn contains(self, address: Address) -> bool {
        (u32::from_be_bytes(address) ^ u32::from_be_bytes(self.address)) & self.mask() == 0
    }

    pub fn is_broadcast(self, address: Address) -> bool {
        address == BROADCAST
            || self.contains(address) && u32::from_be_bytes(address) | self.mask() == u32::MAX
    }

    /// Whether another machine or this one can have the address.
    pub fn has_place_for(self, address: Address) -> bool {
        self.contains(address)
            && !self.is_broadcast(address)
            && u32::from_be_bytes(address) & !self.mask() != 0
    }
}
