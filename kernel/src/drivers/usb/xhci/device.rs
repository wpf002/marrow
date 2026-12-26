//! The memory of one device.

use super::contexts::Place;
use super::interrupt_pipe::{InterruptPipe, PipeState};
use super::rings::ProducerRing;
use crate::drivers::dma::{AddressWidth, DmaBuffer, OutOfDmaMemory, PAGE_SIZE};
use crate::drivers::input::Lights;
use alloc::vec::Vec;

pub struct Device {
    pub place: Place,
    /// The controller writes the state of the device here.
    pub context: DmaBuffer,
    /// What the controller reads during a command.
    pub input_context: DmaBuffer,
    pub control_ring: ProducerRing,
    /// The answers to requests.
    pub data: DmaBuffer,
    /// One for each interface that has a driver.
    pub pipes: Vec<InterruptPipe>,
    pub lights: Option<KeyboardLights>,
}

/// The lights of a device that is a keyboard.
#[derive(Clone, Copy)]
pub struct KeyboardLights {
    pub interface: u8,
    /// What the device was last told to show.
    pub shown: Option<Lights>,
}

impl Device {
    pub fn pipe(&mut self, endpoint: u8) -> Option<&mut InterruptPipe> {
        self.pipes.iter_mut().find(|pipe| pipe.number == endpoint)
    }

    /// The number of an endpoint that has stopped after an error.
    pub fn halted_endpoint(&self) -> Option<u8> {
        let mut pipes = self.pipes.iter();
        pipes.find(|pipe| matches!(pipe.state, PipeState::Halted(_))).map(|pipe| pipe.number)
    }

    pub fn needs_lights(&self, wanted: Lights) -> bool {
        self.lights.is_some_and(|lights| lights.shown != Some(wanted))
    }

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
            ([Some(context), Some(input_context), Some(data)], Ok(control_ring)) => Ok(Self {
                place,
                context,
                input_context,
                control_ring,
                data,
                pipes: Vec::new(),
                lights: None,
            }),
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
            for pipe in self.pipes {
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
