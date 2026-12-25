//! Tests what all drivers build on, with a device that QEMU has for teaching.

use crate::drivers::dma::{self, AddressWidth, DmaBuffer};
use crate::drivers::pci::{InterruptKind, PciDevice};
use crate::drivers::registers::{MappedRegisters, Registers};
use crate::drivers::take_device_without_driver;
use crate::drivers::wait::wait_for;
use crate::error;
use crate::interrupts::InterruptLine;
use crate::memory;
use core::time::Duration;

const VENDOR: u16 = 0x1234;
const DEVICE: u16 = 0x11e8;

const IDENTIFICATION: u64 = 0x00;
const EXPECTED_IDENTIFICATION: u32 = 0x0100_00ed;
/// Reads back inverted.
const LIVENESS: u64 = 0x04;
const RAISE_INTERRUPT: u64 = 0x60;
const ACKNOWLEDGE_INTERRUPT: u64 = 0x64;
const DMA_SOURCE: u64 = 0x80;
const DMA_TARGET: u64 = 0x88;
const DMA_LENGTH: u64 = 0x90;
const DMA_COMMAND: u64 = 0x98;
const DMA_START: u32 = 1 << 0;
const DMA_TO_MEMORY: u32 = 1 << 1;
/// Where the device has a buffer of its own, in its own address space.
const DEVICE_BUFFER: u64 = 0x4_0000;

const TIME_LIMIT: Duration = Duration::from_secs(5);
const HALF: usize = dma::PAGE_SIZE;

pub fn pci() -> bool {
    let free_frames = memory::free_frame_count();
    let Some(device) = take_device_without_driver(VENDOR, DEVICE) else {
        error!("pci: the device wasn't found");
        return false;
    };
    device.enable_registers();
    // SAFETY: the test gives the device only addresses in a buffer that it frees at the end.
    let registers = match unsafe { device.map_bar(0) } {
        Ok(registers) => registers,
        Err(error) => {
            error!("pci: {error}");
            return false;
        }
    };
    registers.write_u32(LIVENESS, 0x1234_5678);
    let identification = registers.read_u32(IDENTIFICATION);
    let liveness = registers.read_u32(LIVENESS);
    if identification != EXPECTED_IDENTIFICATION || liveness != !0x1234_5678 {
        error!("pci: read {identification:#x} and {liveness:#x}");
        return false;
    }
    // The page tables for the registers stay.
    let page_tables = free_frames - memory::free_frame_count();
    interrupts_arrive(&device, &registers)
        && dma_reaches_the_buffer(&device, &registers)
        && all_frames_are_back(free_frames - page_tables)
}

fn interrupts_arrive(device: &PciDevice, registers: &MappedRegisters) -> bool {
    let line = InterruptLine::allocate().expect("no driver uses many lines");
    // SAFETY: nothing has used the device since the machine was reset.
    unsafe { device.enable_dma() };
    let kind = device.enable_interrupts(line);
    if kind != Ok(InterruptKind::Msi) {
        error!("pci: the interrupts are {kind:?}");
        return false;
    }
    for expected in 1..=3 {
        registers.write_u32(RAISE_INTERRUPT, 1);
        let has_arrived = line.wait_until(TIME_LIMIT, || line.count() == expected);
        registers.write_u32(ACKNOWLEDGE_INTERRUPT, 1);
        if !has_arrived {
            error!("pci: {} interrupts arrived, not {expected}", line.count());
            return false;
        }
    }
    device.disable_interrupts();
    true
}

/// Sends a pattern to the device and gets it back in the other half of the buffer. Once DMA is
/// stopped, that must have no effect.
fn dma_reaches_the_buffer(device: &PciDevice, registers: &MappedRegisters) -> bool {
    let mut buffer = match DmaBuffer::allocate(2 * HALF, AddressWidth::Bits32) {
        Ok(buffer) => buffer,
        Err(error) => {
            error!("pci: {error}");
            return false;
        }
    };
    let pattern = |offset: usize| (offset * 7 + 1) as u8;
    for offset in 0..HALF {
        buffer.write(offset, pattern(offset));
    }
    dma::before_handing_over();
    let target = buffer.physical_address(HALF);
    let mut holds = copy(registers, buffer.physical_address(0), DEVICE_BUFFER, DMA_START)
        && copy(registers, DEVICE_BUFFER, target, DMA_START | DMA_TO_MEMORY);
    dma::after_taking_back();
    holds &= (0..HALF).all(|offset| buffer.read::<u8>(HALF + offset) == pattern(offset));
    if !holds {
        error!("pci: the pattern didn't come back");
    }

    let is_stopped = device.stop_dma();
    buffer.clear(HALF, HALF);
    copy(registers, DEVICE_BUFFER, target, DMA_START | DMA_TO_MEMORY);
    let is_untouched = (0..HALF).all(|offset| buffer.read::<u8>(HALF + offset) == 0);
    if !is_stopped || !is_untouched {
        error!("pci: stopped {is_stopped}, untouched {is_untouched}");
        return false;
    }
    // SAFETY: the device has stopped.
    unsafe { buffer.release() };
    holds
}

/// Returns false if the device doesn't finish.
fn copy(registers: &MappedRegisters, source: u64, target: u64, command: u32) -> bool {
    registers.write_u32(DMA_SOURCE, source as u32);
    registers.write_u32(DMA_TARGET, target as u32);
    registers.write_u32(DMA_LENGTH, HALF as u32);
    registers.write_u32(DMA_COMMAND, command);
    wait_for(TIME_LIMIT, || registers.read_u32(DMA_COMMAND) & DMA_START == 0)
}

fn all_frames_are_back(expected: u64) -> bool {
    let free_frames = memory::free_frame_count();
    if free_frames != expected {
        error!("pci: {free_frames} frames are free, not {expected}");
    }
    free_frames == expected
}

pub const TESTS_WITH_HIGH_BUFFERS: [&str; 4] =
    ["storage-write-high", "storage-check-high", "keys-high", "network-under-load-high"];
const LOW_MEMORY_END: u64 = 1 << 32;

/// Takes all frames below 4 GiB for good, so that the drivers get their buffers above.
pub fn use_up_low_memory() {
    while let Some(frame) = memory::allocate_frame() {
        if frame >= LOW_MEMORY_END {
            // SAFETY: the frame was just allocated and never used.
            unsafe { memory::free_frame(frame) };
            return;
        }
    }
}

pub fn is_low_memory_used_up() -> bool {
    let is_used_up = DmaBuffer::allocate(1, AddressWidth::Bits32).is_err();
    if !is_used_up {
        error!("there is free memory below 4 GiB");
    }
    is_used_up
}
