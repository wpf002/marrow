//! The endpoint through which a keyboard or a mouse sends its reports.

use super::contexts::context_number;
use super::rings::ProducerRing;
use super::trb::{CompletionCode, Trb};
use crate::drivers::dma::{AddressWidth, DmaBuffer, OutOfDmaMemory, PAGE_SIZE, after_taking_back};
use crate::drivers::input::{Keyboard, Mouse};
use crate::drivers::usb::descriptors::InterruptInEndpoint;
use crate::drivers::usb::{boot_keyboard, boot_mouse};

/// So many reports can come before the kernel has handled the first.
const REPORT_COUNT: usize = 4;
const SPACE_PER_REPORT: usize = PAGE_SIZE / REPORT_COUNT;

/// What the reports are for. Dropping it releases everything that is held down.
pub enum ReportSink {
    Keyboard(Keyboard),
    Mouse(Mouse),
}

impl ReportSink {
    const fn report_size(&self) -> usize {
        match self {
            Self::Keyboard(_) => boot_keyboard::REPORT_SIZE,
            Self::Mouse(_) => boot_mouse::REPORT_SIZE,
        }
    }

    fn take(&self, report: &[u8]) {
        match self {
            Self::Keyboard(keyboard) => {
                if let Some(held) = boot_keyboard::held_keys(report) {
                    keyboard.set_held(held);
                }
            }
            Self::Mouse(mouse) => {
                if let Some(report) = boot_mouse::read_report(report) {
                    mouse.report(report);
                }
            }
        }
    }

    fn release_all(&self) {
        match self {
            Self::Keyboard(keyboard) => keyboard.release_all(),
            Self::Mouse(mouse) => mouse.release_all(),
        }
    }
}

const LARGEST_REPORT: usize = if boot_keyboard::REPORT_SIZE > boot_mouse::REPORT_SIZE {
    boot_keyboard::REPORT_SIZE
} else {
    boot_mouse::REPORT_SIZE
};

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
    sink: ReportSink,
}

impl InterruptPipe {
    pub fn allocate(
        endpoint: InterruptInEndpoint,
        width: AddressWidth,
        sink: ReportSink,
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
            sink,
        })
    }

    pub fn release_all(&self) {
        self.sink.release_all();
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
            self.sink.release_all();
            return false;
        }
        self.errors_in_a_row = 0;
        after_taking_back();
        let length = u32::from(self.endpoint.packet_size).saturating_sub(missing) as usize;
        let mut report = [0; LARGEST_REPORT];
        let report = &mut report[..length.min(self.sink.report_size())];
        self.reports.copy_to(index * SPACE_PER_REPORT, report);
        self.sink.take(report);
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
