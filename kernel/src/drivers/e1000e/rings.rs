//! The descriptor rings of the 82574, in the legacy format of its datasheet.

use crate::drivers::dma::{
    AddressWidth, DmaBuffer, OutOfDmaMemory, after_taking_back, before_handing_over,
};
use crate::drivers::network::SMALLEST_FRAME_ON_WIRE;

/// The ring's size in bytes must be a multiple of 128.
pub const DESCRIPTOR_COUNT: usize = 128;
const DESCRIPTOR_SIZE: usize = 16;
pub const RING_SIZE: usize = DESCRIPTOR_COUNT * DESCRIPTOR_SIZE;
/// As the card is told. No frame that it accepts is longer, so each has one descriptor.
pub const BUFFER_SIZE: usize = 2048;

const LENGTH: usize = 8;
const TRANSMIT_COMMAND: usize = 11;
/// Received frames have their errors in the byte after it.
const STATUS: usize = 12;

const DONE: u8 = 1 << 0;
const LAST_OF_FRAME: u8 = 1 << 1;
/// Checksum, symbol, sequence, carrier and data errors. The others are about checksums in the
/// contents, which the card isn't asked to check.
const FRAME_ERRORS: u8 = 0b1001_0111;

const COMMAND_LAST_OF_FRAME: u8 = 1 << 0;
const COMMAND_ADD_CHECKSUM: u8 = 1 << 1;
const COMMAND_REPORT: u8 = 1 << 3;

/// Descriptors with one buffer for each.
struct Ring {
    descriptors: DmaBuffer,
    buffers: DmaBuffer,
}

impl Ring {
    fn allocate() -> Result<Self, OutOfDmaMemory> {
        let mut descriptors = DmaBuffer::allocate(RING_SIZE, AddressWidth::Bits64)?;
        let buffers = DmaBuffer::allocate(DESCRIPTOR_COUNT * BUFFER_SIZE, AddressWidth::Bits64)?;
        for index in 0..DESCRIPTOR_COUNT {
            let buffer = buffers.physical_address(index * BUFFER_SIZE);
            descriptors.write(index * DESCRIPTOR_SIZE, buffer);
        }
        Ok(Self { descriptors, buffers })
    }

    /// True if the card is done with the descriptor.
    fn is_done(&self, index: usize) -> bool {
        let status: u8 = self.descriptors.read(index * DESCRIPTOR_SIZE + STATUS);
        status & DONE != 0
    }
}

fn next(index: usize) -> usize {
    (index + 1) % DESCRIPTOR_COUNT
}

pub struct TransmitRing {
    ring: Ring,
    /// Where the next frame goes. The card stops before it.
    tail: usize,
    /// The oldest descriptor that the card may not have finished.
    oldest: usize,
}

impl TransmitRing {
    pub fn allocate() -> Result<Self, OutOfDmaMemory> {
        Ok(Self { ring: Ring::allocate()?, tail: 0, oldest: 0 })
    }

    pub fn address(&self) -> u64 {
        self.ring.descriptors.physical_address(0)
    }

    /// Returns the new tail for the card, or `None` if the ring is full. Pads short frames. The
    /// frame must have been checked with `check_frame_length`.
    pub fn push(&mut self, frame: &[u8]) -> Option<u32> {
        while self.oldest != self.tail && self.ring.is_done(self.oldest) {
            self.oldest = next(self.oldest);
        }
        // A full ring would look like an empty one to the card.
        if next(self.tail) == self.oldest {
            return None;
        }
        let buffer = self.tail * BUFFER_SIZE;
        self.ring.buffers.copy_from(buffer, frame);
        let length = frame.len().max(SMALLEST_FRAME_ON_WIRE);
        self.ring.buffers.clear(buffer + frame.len(), length - frame.len());
        let descriptor = self.tail * DESCRIPTOR_SIZE;
        let descriptors = &mut self.ring.descriptors;
        descriptors.write(descriptor + LENGTH, length as u32);
        descriptors.write(descriptor + STATUS, 0_u32);
        let command = COMMAND_LAST_OF_FRAME | COMMAND_ADD_CHECKSUM | COMMAND_REPORT;
        descriptors.write(descriptor + TRANSMIT_COMMAND, command);
        before_handing_over();
        self.tail = next(self.tail);
        Some(self.tail as u32)
    }
}

/// What the card says about the next descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arrival {
    /// A frame at this offset of [`ReceiveRing::buffers`]. The length is unchecked.
    Frame { offset: usize, length: usize },
    /// The end of a frame with an error or with more than one descriptor.
    Malformed,
    /// A part of a frame whose end is still to come.
    Part,
}

pub struct ReceiveRing {
    ring: Ring,
    /// The descriptor that the card fills next.
    next: usize,
    is_inside_frame: bool,
}

impl ReceiveRing {
    /// The first tail for the card. All descriptors but one are its own.
    pub const FIRST_TAIL: u32 = DESCRIPTOR_COUNT as u32 - 1;

    pub fn allocate() -> Result<Self, OutOfDmaMemory> {
        Ok(Self { ring: Ring::allocate()?, next: 0, is_inside_frame: false })
    }

    pub fn address(&self) -> u64 {
        self.ring.descriptors.physical_address(0)
    }

    pub fn buffers(&self) -> &DmaBuffer {
        &self.ring.buffers
    }

    pub fn has_arrival(&self) -> bool {
        self.ring.is_done(self.next)
    }

    /// Looks at the next descriptor. It stays the kernel's until [`Self::give_back`].
    pub fn arrival(&mut self) -> Option<Arrival> {
        let descriptor = self.next * DESCRIPTOR_SIZE;
        let [status, errors] = self.ring.descriptors.read::<u16>(descriptor + STATUS).to_le_bytes();
        if status & DONE == 0 {
            return None;
        }
        after_taking_back();
        let length = self.ring.descriptors.read::<u16>(descriptor + LENGTH);
        let has_earlier_part = self.is_inside_frame;
        self.is_inside_frame = status & LAST_OF_FRAME == 0;
        Some(if self.is_inside_frame {
            Arrival::Part
        } else if has_earlier_part
            || errors & FRAME_ERRORS != 0
            || usize::from(length) > BUFFER_SIZE
        {
            Arrival::Malformed
        } else {
            Arrival::Frame { offset: self.next * BUFFER_SIZE, length: length.into() }
        })
    }

    /// Returns the new tail for the card, which is the descriptor that it now has back. So the card
    /// never gets the one that the kernel looks at next.
    pub fn give_back(&mut self) -> u32 {
        let descriptor = self.next * DESCRIPTOR_SIZE;
        // The card overwrote only what follows the address.
        self.ring.descriptors.write(descriptor + LENGTH, 0_u64);
        before_handing_over();
        let tail = self.next;
        self.next = next(self.next);
        tail as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::dma::DmaValue;

    const RECEIVE_ERRORS: usize = STATUS + 1;

    fn field<T: DmaValue>(ring: &Ring, index: usize, field: usize) -> T {
        ring.descriptors.read(index * DESCRIPTOR_SIZE + field)
    }

    fn receive(ring: &mut ReceiveRing, status: u8, errors: u8, length: u16) -> Option<Arrival> {
        let descriptor = ring.next * DESCRIPTOR_SIZE;
        ring.ring.descriptors.write(descriptor + LENGTH, length);
        ring.ring.descriptors.write(descriptor + STATUS, status);
        ring.ring.descriptors.write(descriptor + RECEIVE_ERRORS, errors);
        ring.arrival()
    }

    #[test]
    fn frames_are_padded_and_described() {
        let mut ring = TransmitRing::allocate().unwrap();
        ring.ring.buffers.write(20, 0xff_u8);
        assert_eq!(ring.push(&[7; 14]), Some(1));
        assert_eq!(field::<u16>(&ring.ring, 0, LENGTH), 60);
        assert_eq!(field::<u8>(&ring.ring, 0, TRANSMIT_COMMAND), 0b1011);
        assert_eq!(ring.ring.buffers.read::<u8>(13), 7);
        assert!((14..60).all(|offset| ring.ring.buffers.read::<u8>(offset) == 0));
        assert_eq!(field::<u64>(&ring.ring, 1, 0), ring.ring.buffers.physical_address(2048));
    }

    #[test]
    fn a_full_transmit_ring_takes_more_once_the_card_is_done() {
        let mut ring = TransmitRing::allocate().unwrap();
        for number in 1..DESCRIPTOR_COUNT {
            assert_eq!(ring.push(&[0; 60]), Some(number as u32));
        }
        assert_eq!(ring.push(&[0; 60]), None);
        // Only the oldest frame counts, whatever else the card claims.
        ring.ring.descriptors.write(5 * DESCRIPTOR_SIZE + STATUS, DONE);
        assert_eq!(ring.push(&[0; 60]), None);
        ring.ring.descriptors.write(STATUS, DONE);
        assert_eq!(ring.push(&[0; 60]), Some(0));
        assert_eq!(ring.push(&[0; 60]), None);
    }

    #[test]
    fn received_descriptors_are_judged() {
        let mut ring = ReceiveRing::allocate().unwrap();
        assert_eq!(ring.arrival(), None);
        let whole = DONE | LAST_OF_FRAME;
        for (status, errors, length, expected) in [
            (whole, 0, 60, Arrival::Frame { offset: 0, length: 60 }),
            (whole, 0x20, 0, Arrival::Frame { offset: BUFFER_SIZE, length: 0 }),
            (whole, 0x01, 60, Arrival::Malformed),
            (whole, 0, 2049, Arrival::Malformed),
            (DONE, 0, 2048, Arrival::Part),
            (DONE, 0, 2048, Arrival::Part),
            (whole, 0, 60, Arrival::Malformed),
            (whole, 0, 61, Arrival::Frame { offset: 7 * BUFFER_SIZE, length: 61 }),
        ] {
            let index = ring.next;
            assert_eq!(receive(&mut ring, status, errors, length), Some(expected));
            assert_eq!(ring.give_back(), index as u32);
            assert!(!ring.ring.is_done(index));
        }
    }

    #[test]
    fn the_receive_ring_wraps() {
        let mut ring = ReceiveRing::allocate().unwrap();
        for number in 0..3 * DESCRIPTOR_COUNT {
            assert!(!ring.has_arrival());
            assert!(receive(&mut ring, DONE | LAST_OF_FRAME, 0, 60).is_some());
            assert_eq!(ring.give_back() as usize, number % DESCRIPTOR_COUNT);
        }
    }
}
