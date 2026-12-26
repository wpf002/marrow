//! Numbers and addresses in packets, which have the highest byte first.

use abi::Address;

pub(crate) fn read<const SIZE: usize>(bytes: &[u8], at: usize) -> Option<[u8; SIZE]> {
    bytes.get(at..)?.first_chunk().copied()
}

pub(crate) fn read_u16(bytes: &[u8], at: usize) -> Option<u16> {
    read(bytes, at).map(u16::from_be_bytes)
}

pub(crate) fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    read(bytes, at).map(u32::from_be_bytes)
}

pub(crate) const UNSPECIFIED: Address = [0; 4];
pub(crate) const BROADCAST: Address = [255; 4];
pub(crate) const LOOPBACK: Address = [127, 0, 0, 1];

pub(crate) fn is_loopback(address: Address) -> bool {
    address[0] == LOOPBACK[0]
}

/// Whether one machine can have this address on a network, going by the address alone.
pub(crate) fn is_host(address: Address) -> bool {
    const FIRST_GROUP: u8 = 224;
    address[0] != 0 && !is_loopback(address) && address[0] < FIRST_GROUP
}
