//! Memory for one request, which a thread owns while it uses it.

use crate::drivers::dma::{AddressWidth, DmaBuffer, OutOfDmaMemory, PAGE_SIZE};
use alloc::vec::Vec;

/// The most data that one command can move.
pub const DATA_SIZE: usize = 128 * 1024;
/// Data starts here. The page before it is for what the driver must put in memory to describe it.
const DATA_OFFSET: usize = PAGE_SIZE;

/// Data goes through this memory, because a caller's buffer can have any address and is not
/// contiguous for the device.
pub struct Slot {
    pub index: usize,
    pub buffer: DmaBuffer,
}

impl Slot {
    pub fn data_address(&self) -> u64 {
        self.buffer.physical_address(DATA_OFFSET)
    }

    pub fn fill(&mut self, data: &[u8]) {
        self.buffer.copy_from(DATA_OFFSET, data);
    }

    pub fn copy_data_to(&self, target: &mut [u8]) {
        self.buffer.copy_to(DATA_OFFSET, target);
    }
}

/// Allocates all slots or none. No device may know them yet if one is missing.
pub fn allocate_slots(count: usize, width: AddressWidth) -> Result<Vec<Slot>, OutOfDmaMemory> {
    let mut slots = Vec::with_capacity(count);
    for index in 0..count {
        match DmaBuffer::allocate(DATA_OFFSET + DATA_SIZE, width) {
            Ok(buffer) => slots.push(Slot { index, buffer }),
            Err(error) => {
                for Slot { buffer, .. } in slots {
                    // SAFETY: no device has learned of the buffer.
                    unsafe { buffer.release() };
                }
                return Err(error);
            }
        }
    }
    Ok(slots)
}
