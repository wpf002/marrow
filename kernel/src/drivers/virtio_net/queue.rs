//! A split virtqueue whose descriptors each have a buffer of their own for good.

use crate::drivers::dma::{
    AddressWidth, DmaBuffer, OutOfDmaMemory, after_taking_back, before_handing_over,
    between_write_and_read,
};
use alloc::vec;
use alloc::vec::Vec;

const LARGEST_SIZE: u16 = 256;
/// Room for the header and the largest frame.
pub const BUFFER_SIZE: usize = 2048;

const DESCRIPTOR_SIZE: usize = 16;
const DESCRIPTOR_LENGTH: usize = 8;
const DESCRIPTOR_FLAGS: usize = 12;
const DEVICE_WRITES: u16 = 1 << 1;
/// In both rings: flags, an index that only grows, and the entries.
const INDEX: usize = 2;
const ENTRIES: usize = 4;
const AVAILABLE_ENTRY_SIZE: usize = 2;
const USED_ENTRY_SIZE: usize = 8;
const USED_ENTRY_LENGTH: usize = 4;
/// Each side sets it for the other: "don't tell me about new entries".
const FLAG_SILENT: u16 = 1 << 0;

/// The device has broken the rules of the queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BrokenQueue;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Used {
    pub buffer: u16,
    /// How much the device says that it wrote. Unchecked.
    pub length: u32,
}

pub struct Queue {
    /// Descriptors, the ring of available buffers and the ring of used ones.
    rings: DmaBuffer,
    pub buffers: DmaBuffer,
    size: u16,
    available_index: u16,
    used_index: u16,
    /// Which buffers the device has.
    is_available: Vec<bool>,
}

impl Queue {
    /// `largest_size` is what the device can do.
    pub fn allocate(largest_size: u16, device_writes: bool) -> Result<Self, OutOfDmaMemory> {
        let size = Self::choose_size(largest_size);
        let entries = usize::from(size);
        let end = used_ring(size) + ENTRIES + entries * USED_ENTRY_SIZE;
        let mut rings = DmaBuffer::allocate(end, AddressWidth::Bits64)?;
        let buffers = DmaBuffer::allocate(entries * BUFFER_SIZE, AddressWidth::Bits64)?;
        for index in 0..entries {
            let descriptor = index * DESCRIPTOR_SIZE;
            rings.write(descriptor, buffers.physical_address(index * BUFFER_SIZE));
            let flags = if device_writes { DEVICE_WRITES } else { 0 };
            rings.write(descriptor + DESCRIPTOR_FLAGS, flags);
        }
        let is_available = vec![false; entries];
        Ok(Self { rings, buffers, size, available_index: 0, used_index: 0, is_available })
    }

    /// The size must be a power of two. That of the device is one if it follows the rules.
    fn choose_size(largest: u16) -> u16 {
        1 << largest.clamp(1, LARGEST_SIZE).ilog2()
    }

    pub fn size(&self) -> u16 {
        self.size
    }

    /// The addresses of the descriptors, the available ring and the used ring.
    pub fn addresses(&self) -> [u64; 3] {
        [0, available_ring(self.size), used_ring(self.size)]
            .map(|offset| self.rings.physical_address(offset))
    }

    /// Hands a buffer to the device, with so many bytes to read or to write. The kernel must have
    /// the buffer.
    pub fn push(&mut self, buffer: u16, length: usize) {
        let index = usize::from(buffer);
        assert!(!self.is_available[index] && length <= BUFFER_SIZE);
        self.is_available[index] = true;
        self.rings.write(index * DESCRIPTOR_SIZE + DESCRIPTOR_LENGTH, length as u32);
        let ring = available_ring(self.size);
        let entry = usize::from(self.available_index % self.size) * AVAILABLE_ENTRY_SIZE;
        self.rings.write(ring + ENTRIES + entry, buffer);
        before_handing_over();
        self.available_index = self.available_index.wrapping_add(1);
        self.rings.write(ring + INDEX, self.available_index);
    }

    /// Whether the device wants to be told about what was pushed.
    pub fn wants_notification(&self) -> bool {
        // Otherwise the device could go to sleep between the two, and nobody would wake it.
        between_write_and_read();
        self.rings.read::<u16>(used_ring(self.size)) & FLAG_SILENT == 0
    }

    pub fn set_interrupts(&mut self, are_wanted: bool) {
        let flags = if are_wanted { 0 } else { FLAG_SILENT };
        self.rings.write(available_ring(self.size), flags);
        // The caller looks for used buffers next, which the device may have added without a word.
        between_write_and_read();
    }

    pub fn has_used(&self) -> bool {
        self.device_index() != self.used_index
    }

    fn device_index(&self) -> u16 {
        self.rings.read(used_ring(self.size) + INDEX)
    }

    /// Takes back the next buffer that the device is done with.
    pub fn pop(&mut self) -> Result<Option<Used>, BrokenQueue> {
        let waiting = self.device_index().wrapping_sub(self.used_index);
        if waiting == 0 {
            return Ok(None);
        }
        if waiting > self.size {
            return Err(BrokenQueue);
        }
        after_taking_back();
        let entry = usize::from(self.used_index % self.size) * USED_ENTRY_SIZE;
        let entry = used_ring(self.size) + ENTRIES + entry;
        let id: u32 = self.rings.read(entry);
        let length = self.rings.read(entry + USED_ENTRY_LENGTH);
        let is_available = self.is_available.get_mut(id as usize).ok_or(BrokenQueue)?;
        if !core::mem::take(is_available) {
            return Err(BrokenQueue);
        }
        self.used_index = self.used_index.wrapping_add(1);
        Ok(Some(Used { buffer: id as u16, length }))
    }
}

fn available_ring(size: u16) -> usize {
    usize::from(size) * DESCRIPTOR_SIZE
}

/// Must be a multiple of 4.
fn used_ring(size: u16) -> usize {
    let end = available_ring(size) + ENTRIES + usize::from(size) * AVAILABLE_ENTRY_SIZE;
    end.next_multiple_of(4)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn use_buffer(queue: &mut Queue, id: u32, length: u32) {
        let ring = used_ring(queue.size);
        let index: u16 = queue.rings.read(ring + INDEX);
        let entry = ring + ENTRIES + usize::from(index % queue.size) * USED_ENTRY_SIZE;
        queue.rings.write(entry, id);
        queue.rings.write(entry + USED_ENTRY_LENGTH, length);
        queue.rings.write(ring + INDEX, index.wrapping_add(1));
    }

    #[test]
    fn sizes_are_powers_of_two_within_bounds() {
        let sizes = [0, 1, 2, 3, 255, 256, 1024, u16::MAX].map(Queue::choose_size);
        assert_eq!(sizes, [1, 1, 2, 2, 128, 256, 256, 256]);
    }

    #[test]
    fn descriptors_and_rings_follow_the_specification() {
        let mut queue = Queue::allocate(8, true).unwrap();
        let [descriptors, available, used] = queue.addresses();
        assert_eq!((available - descriptors, used - descriptors), (128, 128 + 4 + 16));
        queue.push(3, 100);
        assert_eq!(queue.rings.read::<u64>(48), queue.buffers.physical_address(3 * BUFFER_SIZE));
        assert_eq!(queue.rings.read::<u32>(56), 100);
        assert_eq!(queue.rings.read::<u16>(60), DEVICE_WRITES);
        assert_eq!(queue.rings.read::<u16>(128 + 2), 1);
        assert_eq!(queue.rings.read::<u16>(128 + 4), 3);
        queue.set_interrupts(false);
        assert_eq!(queue.rings.read::<u16>(128), FLAG_SILENT);
        assert!(queue.wants_notification());
        queue.rings.write(148, FLAG_SILENT);
        assert!(!queue.wants_notification());
    }

    #[test]
    fn indexes_wrap_and_buffers_return_in_any_order() {
        let mut queue = Queue::allocate(4, false).unwrap();
        for round in 0..40_000 {
            queue.push(0, 60);
            queue.push(2, 60);
            assert_eq!(queue.pop(), Ok(None));
            use_buffer(&mut queue, 2, round);
            use_buffer(&mut queue, 0, 1);
            assert!(queue.has_used());
            assert_eq!(queue.pop(), Ok(Some(Used { buffer: 2, length: round })));
            assert_eq!(queue.pop(), Ok(Some(Used { buffer: 0, length: 1 })));
            assert!(!queue.has_used());
        }
    }

    #[test]
    fn a_device_that_breaks_the_rules_is_noticed() {
        for id in [1, 4, 0x1_0000, u32::MAX] {
            let mut queue = Queue::allocate(4, true).unwrap();
            queue.push(0, 60);
            use_buffer(&mut queue, id, 60);
            assert_eq!(queue.pop(), Err(BrokenQueue));
        }
        let mut queue = Queue::allocate(4, true).unwrap();
        queue.push(0, 60);
        use_buffer(&mut queue, 0, 60);
        use_buffer(&mut queue, 0, 60);
        assert!(queue.pop().is_ok());
        assert_eq!(queue.pop(), Err(BrokenQueue));
        let index = used_ring(4) + INDEX;
        queue.rings.write(index, 100_u16);
        assert_eq!(queue.pop(), Err(BrokenQueue));
    }
}
