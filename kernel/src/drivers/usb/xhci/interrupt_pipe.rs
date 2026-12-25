//! The endpoint through which a keyboard sends its reports.

use super::contexts::context_number;
use super::rings::ProducerRing;
use super::trb::{CompletionCode, Trb};
use crate::drivers::dma::{AddressWidth, DmaBuffer, OutOfDmaMemory, PAGE_SIZE, after_taking_back};
use crate::drivers::input::Keyboard;
use crate::drivers::usb::boot_keyboard::{REPORT_SIZE, held_keys};
use crate::drivers::usb::descriptors::InterruptInEndpoint;

/// So many reports can come before the kernel has handled the first.
const REPORT_COUNT: usize = 4;
const SPACE_PER_REPORT: usize = PAGE_SIZE / REPORT_COUNT;

pub enum PipeState {
    Running,
    /// The controller has stopped the endpoint after an error with this code.
    Halted(CompletionCode),
}

pub struct InterruptPipe {
    pub endpoint: InterruptInEndpoint,
    /// The number of its context, which is also its number for doorbells and in events.
    pub number: u8,
    pub ring: ProducerRing,
    pub state: PipeState,
    /// Without a report in between.
    pub errors_in_a_row: u32,
    /// One place for each block, used in turn.
    reports: DmaBuffer,
    /// The blocks that the controller has, each at the index of its report.
    blocks: [Option<u64>; REPORT_COUNT],
    /// The report that the oldest block is for.
    oldest: usize,
    pub keyboard: Keyboard,
}

impl InterruptPipe {
    pub fn allocate(
        endpoint: InterruptInEndpoint,
        width: AddressWidth,
        keyboard: Keyboard,
    ) -> Result<Self, OutOfDmaMemory> {
        let reports = DmaBuffer::allocate(PAGE_SIZE, width)?;
        let ring = match ProducerRing::allocate(width) {
            Ok(ring) => ring,
            Err(error) => {
                // SAFETY: the buffer is new.
                unsafe { reports.release() };
                return Err(error);
            }
        };
        Ok(Self {
            endpoint,
            number: context_number(endpoint),
            ring,
            state: PipeState::Running,
            errors_in_a_row: 0,
            reports,
            blocks: [None; REPORT_COUNT],
            oldest: 0,
            keyboard,
        })
    }

    /// Asks for reports. The controller has none of the pipe's blocks when this is called.
    pub fn fill(&mut self) {
        self.state = PipeState::Running;
        self.oldest = 0;
        for index in 0..REPORT_COUNT {
            self.request_report(index);
        }
    }

    fn request_report(&mut self, index: usize) {
        let buffer = self.reports.physical_address(index * SPACE_PER_REPORT);
        // A shorter block would make a longer packet an error.
        let block = self.ring.push(Trb::normal(buffer, self.endpoint.packet_size.into()));
        self.blocks[index] = Some(block);
    }

    /// Takes the end of a block. Returns true if there are new blocks for the controller.
    pub fn handle(&mut self, block: u64, code: CompletionCode, missing: u32) -> bool {
        let Some(index) = self.blocks.iter().position(|entry| *entry == Some(block)) else {
            return false;
        };
        if !code.has_moved_data() {
            self.state = PipeState::Halted(code);
            self.errors_in_a_row += 1;
            self.keyboard.release_all();
            return false;
        }
        self.errors_in_a_row = 0;
        after_taking_back();
        let length = u32::from(self.endpoint.packet_size).saturating_sub(missing) as usize;
        let mut report = [0; REPORT_SIZE];
        let report = &mut report[..length.min(REPORT_SIZE)];
        self.reports.copy_to(index * SPACE_PER_REPORT, report);
        if let Some(held) = held_keys(report) {
            self.keyboard.set_held(held);
        }
        // Blocks end in order. If the event of an earlier one is missing, it has ended as well.
        loop {
            let ended = self.oldest;
            self.oldest = (ended + 1) % REPORT_COUNT;
            self.request_report(ended);
            if ended == index {
                return true;
            }
        }
    }

    /// # Safety
    /// As for [`DmaBuffer::release`].
    pub unsafe fn release(self) {
        // SAFETY: the caller vouches for the controller.
        unsafe {
            self.ring.release();
            self.reports.release();
        }
    }
}
