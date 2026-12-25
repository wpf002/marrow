//! Takes the controller over from the firmware, resets it and gives it its memory.

use super::controller::Controller;
use super::registers::{self, Layout};
use super::rings::{EventRing, ProducerRing};
use crate::drivers::dma::{DmaBuffer, OutOfDmaMemory, PAGE_SIZE};
use crate::drivers::error::DriverError;
use crate::drivers::pci::{FunctionInfo, PciDevice};
use crate::drivers::registers::{MappedRegisters, Registers};
use crate::drivers::wait::wait_for;
use crate::interrupts::InterruptLine;
use crate::log::{self, Level};
use crate::task;
use alloc::vec::Vec;
use core::time::Duration;

/// What firmware may take to let go of the controller.
const HANDOFF_TIME: Duration = Duration::from_secs(1);
const FIRMWARE_OWNS: u32 = 1 << 16;
const KERNEL_OWNS: u32 = 1 << 24;
/// After the ownership bits: what makes the firmware run.
const FIRMWARE_INTERRUPTS: u64 = 4;
const FIRMWARE_INTERRUPT_SOURCES: u32 = 1 << 0 | 1 << 4 | 0b111 << 13;
/// Cleared by writing ones.
const FIRMWARE_INTERRUPT_CAUSES: u32 = 0b111 << 29;

/// The specification asks for 16 ms.
const HALT_TIME: Duration = Duration::from_millis(100);
const RESET_TIME: Duration = Duration::from_secs(2);
/// Some controllers can't answer right after a reset has started.
const RESET_PAUSE: Duration = Duration::from_millis(1);

/// In units of 250 ns: at most one interrupt per millisecond.
const MODERATION: u32 = 4000;

pub fn attach(device: PciDevice) -> Result<(), DriverError> {
    device.enable_registers();
    // SAFETY: the driver gives the controller only addresses of buffers that it frees after the
    // controller has confirmed that it doesn't use them any more.
    let registers = unsafe { device.map_bar(0) }?;
    let layout = Layout::read(&registers).map_err(DriverError::Invalid)?;
    take_over_from_firmware(&registers, &layout);
    reset(&registers, &layout)?;
    if registers.read_u32(layout.operational(registers::PAGE_SIZES)) & registers::PAGE_SIZE_4K == 0
    {
        return Err(DriverError::Unsupported("pages of 4 KiB"));
    }
    route_ports_from_older_controller(&device);
    let line = InterruptLine::allocate().ok_or(DriverError::NoInterruptLine)?;
    let memory = Memory::allocate(&layout)?;
    memory.give_to(&registers, &layout);
    let interrupts = device.enable_interrupts(line)?;
    log::write_to_serial(
        Level::Info,
        format_args!(
            "USB controller at {}: {} ports, {} slots, {} scratchpad pages, interrupts {interrupts:?}",
            device.info().address,
            layout.port_count,
            layout.slot_count,
            layout.scratchpad_count
        ),
    );
    let controller = Controller::new(device, registers, layout, line, interrupts, memory);
    task::spawn("USB", move || controller.run())?;
    Ok(())
}

/// Firmware that doesn't answer loses the controller anyway.
fn take_over_from_firmware(registers: &MappedRegisters, layout: &Layout) {
    let Some(handoff) = layout.firmware_handoff(registers) else { return };
    registers.write_u32(handoff, registers.read_u32(handoff) | KERNEL_OWNS);
    let has_let_go = wait_for(HANDOFF_TIME, || registers.read_u32(handoff) & FIRMWARE_OWNS == 0);
    if !has_let_go {
        registers.write_u32(handoff, registers.read_u32(handoff) & !FIRMWARE_OWNS | KERNEL_OWNS);
        log::write_to_serial(Level::Info, format_args!("the firmware kept the USB controller"));
    }
    let interrupts = handoff + FIRMWARE_INTERRUPTS;
    let kept = registers.read_u32(interrupts) & !FIRMWARE_INTERRUPT_SOURCES;
    registers.write_u32(interrupts, kept | FIRMWARE_INTERRUPT_CAUSES);
}

fn reset(registers: &MappedRegisters, layout: &Layout) -> Result<(), DriverError> {
    let command = layout.operational(registers::COMMAND);
    let status = layout.operational(registers::STATUS);
    let is_ready = || registers.read_u32(status) & registers::STATUS_NOT_READY == 0;
    // All other registers may be written only then.
    if !wait_for(RESET_TIME, is_ready) {
        return Err(DriverError::TimedOut("the controller isn't ready"));
    }
    let stopped =
        registers.read_u32(command) & !(registers::COMMAND_RUN | registers::COMMAND_INTERRUPTS);
    registers.write_u32(command, stopped);
    if !wait_for(HALT_TIME, || registers.read_u32(status) & registers::STATUS_HALTED != 0) {
        return Err(DriverError::TimedOut("the controller doesn't halt"));
    }
    registers.write_u32(command, registers::COMMAND_RESET);
    task::sleep(RESET_PAUSE);
    let has_ended = || registers.read_u32(command) & registers::COMMAND_RESET == 0 && is_ready();
    if wait_for(RESET_TIME, has_ended) {
        Ok(())
    } else {
        Err(DriverError::TimedOut("the reset doesn't end"))
    }
}

/// The chipsets of Intel's 7 and 8 series have an older controller too, and ports that both can use.
/// Their datasheets describe how to give this one all that the firmware allows.
fn route_ports_from_older_controller(device: &PciDevice) {
    const INTEL: u16 = 0x8086;
    const CHIPSETS: [u16; 3] = [0x1e31, 0x8c31, 0x9c31];
    const USB_2_ROUTING: u16 = 0xd0;
    const USB_2_ROUTING_MASK: u16 = 0xd4;
    const USB_3_ENABLE: u16 = 0xd8;
    const USB_3_ENABLE_MASK: u16 = 0xdc;
    let FunctionInfo { vendor, device: id, .. } = *device.info();
    if vendor != INTEL || !CHIPSETS.contains(&id) {
        return;
    }
    for (register, mask) in [(USB_3_ENABLE, USB_3_ENABLE_MASK), (USB_2_ROUTING, USB_2_ROUTING_MASK)]
    {
        // SAFETY: the registers only decide which controller has a port.
        unsafe { device.write_config_u32(register, device.read_config_u32(mask)) };
    }
}

/// What the controller uses as long as it runs.
pub struct Memory {
    /// The addresses of the devices' contexts. The first one is that of the scratchpad's table.
    pub device_contexts: DmaBuffer,
    pub commands: ProducerRing,
    pub events: EventRing,
    /// Only the controller uses these.
    _scratchpad: Option<Scratchpad>,
}

struct Scratchpad {
    table: DmaBuffer,
    _pages: Vec<DmaBuffer>,
}

impl Memory {
    fn allocate(layout: &Layout) -> Result<Self, OutOfDmaMemory> {
        let width = layout.address_width;
        let mut device_contexts = DmaBuffer::allocate(PAGE_SIZE, width)?;
        let scratchpad = Scratchpad::allocate(layout)?;
        if let Some(scratchpad) = &scratchpad {
            device_contexts.write(0, scratchpad.table.physical_address(0));
        }
        Ok(Self {
            device_contexts,
            commands: ProducerRing::allocate(width)?,
            events: EventRing::allocate(width)?,
            _scratchpad: scratchpad,
        })
    }

    fn give_to(&self, registers: &MappedRegisters, layout: &Layout) {
        let operational = |register| layout.operational(register);
        registers.write_u32(operational(registers::CONFIGURE), layout.slot_count.into());
        let contexts = self.device_contexts.physical_address(0);
        registers.write_u64(operational(registers::DEVICE_CONTEXTS), contexts);
        registers.write_u64(operational(registers::COMMAND_RING), self.commands.position());
        let interrupter = |register| layout.interrupter(register);
        registers.write_u32(interrupter(registers::EVENT_TABLE_SIZE), EventRing::TABLE_ENTRIES);
        registers.write_u64(interrupter(registers::EVENT_DEQUEUE), self.events.position());
        // Makes the controller read the table, so it comes last.
        registers.write_u64(interrupter(registers::EVENT_TABLE), self.events.table_address());
        registers.write_u32(interrupter(registers::INTERRUPTER_MODERATION), MODERATION);
        let enabled = registers::INTERRUPTER_ENABLED | registers::INTERRUPTER_PENDING;
        registers.write_u32(interrupter(registers::INTERRUPTER_MANAGEMENT), enabled);
    }
}

impl Scratchpad {
    fn allocate(layout: &Layout) -> Result<Option<Self>, OutOfDmaMemory> {
        let count = layout.scratchpad_count;
        if count == 0 {
            return Ok(None);
        }
        let mut table = DmaBuffer::allocate(count * size_of::<u64>(), layout.address_width)?;
        let mut pages = Vec::with_capacity(count);
        for index in 0..count {
            let page = DmaBuffer::allocate(PAGE_SIZE, layout.address_width)?;
            table.write(index * size_of::<u64>(), page.physical_address(0));
            pages.push(page);
        }
        Ok(Some(Self { table, _pages: pages }))
    }
}
