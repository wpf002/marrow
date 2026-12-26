//! Frames of Ethernet II.

use crate::wire::{read, read_u16};

pub(crate) type HardwareAddress = [u8; 6];

pub(crate) const HEADER_BYTES: usize = 14;
pub(crate) const BROADCAST: HardwareAddress = [0xff; 6];

const IPV4: u16 = 0x0800;
const ARP: u16 = 0x0806;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Protocol {
    Ipv4,
    Arp,
}

pub(crate) struct Frame<'a> {
    pub destination: HardwareAddress,
    pub source: HardwareAddress,
    /// `None` for all that the stack doesn't know.
    pub protocol: Option<Protocol>,
    pub payload: &'a [u8],
}

pub(crate) fn parse(frame: &[u8]) -> Option<Frame<'_>> {
    Some(Frame {
        destination: read(frame, 0)?,
        source: read(frame, 6)?,
        protocol: match read_u16(frame, 12)? {
            IPV4 => Some(Protocol::Ipv4),
            ARP => Some(Protocol::Arp),
            _ => None,
        },
        payload: frame.get(HEADER_BYTES..)?,
    })
}

/// Whether an address is that of one machine.
pub(crate) fn is_single(address: HardwareAddress) -> bool {
    address[0] & 1 == 0 && address != [0; 6]
}

pub(crate) fn header(
    destination: HardwareAddress,
    source: HardwareAddress,
    protocol: Protocol,
) -> [u8; HEADER_BYTES] {
    let protocol = match protocol {
        Protocol::Ipv4 => IPV4,
        Protocol::Arp => ARP,
    };
    let mut bytes = [0; HEADER_BYTES];
    bytes[..6].copy_from_slice(&destination);
    bytes[6..12].copy_from_slice(&source);
    bytes[12..].copy_from_slice(&protocol.to_be_bytes());
    bytes
}
