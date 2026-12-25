//! The memory of one device.

use super::contexts::Place;
use super::interrupt_pipe::InterruptPipe;
use super::rings::ProducerRing;
use crate::drivers::dma::{AddressWidth, DmaBuffer, OutOfDmaMemory, PAGE_SIZE};

pub struct Device {
    pub place: Place,
    /// The controller writes the state of the device here.
    pub context: DmaBuffer,
    /// What the controller reads during a command.
    pub input_context: DmaBuffer,
    pub control_ring: ProducerRing,
    /// The answers to requests.
    pub data: DmaBuffer,
    /// Only devices that a driver uses have one.
    pub pipe: Option<InterruptPipe>,
}

impl Device {
    pub fn allocate(place: Place, width: AddressWidth) -> Result<Self, OutOfDmaMemory> {
        let mut buffers = [const { None }; 3];
        for index in 0..buffers.len() {
            match DmaBuffer::allocate(PAGE_SIZE, width) {
                Ok(buffer) => buffers[index] = Some(buffer),
                Err(error) => {
                    release_all(buffers.into_iter().flatten());
                    return Err(error);
                }
            }
        }
        match (buffers, ProducerRing::allocate(width)) {
            ([Some(context), Some(input_context), Some(data)], Ok(control_ring)) => {
                Ok(Self { place, context, input_context, control_ring, data, pipe: None })
            }
            (buffers, _) => {
                release_all(buffers.into_iter().flatten());
                Err(OutOfDmaMemory)
            }
        }
    }

    /// # Safety
    /// The controller must have disabled the device's slot, or must never have known the device.
    pub unsafe fn release(self) {
        // SAFETY: the caller vouches for the controller.
        unsafe {
            self.context.release();
            self.input_context.release();
            self.control_ring.release();
            self.data.release();
            if let Some(pipe) = self.pipe {
                pipe.release();
            }
        }
    }
}

/// For buffers that no device has learned of.
fn release_all(buffers: impl Iterator<Item = DmaBuffer>) {
    for buffer in buffers {
        // SAFETY: the callers have just allocated the buffers.
        unsafe { buffer.release() };
    }
}
