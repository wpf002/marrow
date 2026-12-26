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

/// Writes one part after another into a buffer. What doesn't fit is left out, and `finish` then
/// says so.
pub(crate) struct Writer<'a> {
    bytes: &'a mut [u8],
    length: usize,
    did_fit: bool,
}

impl<'a> Writer<'a> {
    pub fn new(bytes: &'a mut [u8]) -> Self {
        Self { bytes, length: 0, did_fit: true }
    }

    pub fn put(&mut self, part: &[u8]) {
        let end = self.length.saturating_add(part.len());
        match self.bytes.get_mut(self.length..end) {
            Some(target) => {
                target.copy_from_slice(part);
                self.length = end;
            }
            None => self.did_fit = false,
        }
    }

    pub fn put_u16(&mut self, number: u16) {
        self.put(&number.to_be_bytes());
    }

    pub fn put_u32(&mut self, number: u32) {
        self.put(&number.to_be_bytes());
    }

    /// The bytes written, if everything fitted.
    pub fn finish(self) -> Option<usize> {
        self.did_fit.then_some(self.length)
    }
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
