//! What a driver does with its function.

use super::bar::{self, BarError};
use super::capability::{self, Capability, PCI_EXPRESS, POWER_MANAGEMENT};
use super::config::{
    COMMAND, COMMAND_BUS_MASTER, COMMAND_INTERRUPT_DISABLE, COMMAND_MEMORY, ConfigSpace, FIRST_BAR,
};
use super::enumerate::FunctionInfo;
use super::message::{self, Message};
use crate::arch::apic;
use crate::drivers::registers::MappedRegisters;
use crate::drivers::wait::wait_for;
use crate::interrupts::InterruptLine;
use crate::memory::MemoryError;
use alloc::sync::Arc;
use core::fmt;
use core::time::Duration;

const NOT_PRESENT: u16 = u16::MAX;

const POWER_CONTROL: u16 = 4;
const POWER_STATE_MASK: u16 = 0b11;
/// How long a function may take to wake up.
const WAKE_TIME: Duration = Duration::from_millis(10);

const EXPRESS_DEVICE_STATUS: u16 = 0x0a;
const EXPRESS_SIZE: u16 = 0x0c;
const TRANSACTIONS_PENDING: u16 = 1 << 5;
/// A transaction that gets no answer ends within 50 ms unless the function was set up otherwise.
const DRAIN_TIME: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PciError {
    Bar(BarError),
    /// The registers can't be mapped.
    Memory(MemoryError),
    /// The device has its interrupt table outside its own memory.
    MessageTable,
}

impl fmt::Display for PciError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bar(error) => write!(formatter, "{error}"),
            Self::Memory(error) => write!(formatter, "can't map registers: {error}"),
            Self::MessageTable => formatter.write_str("the interrupt table is outside its BAR"),
        }
    }
}

impl From<BarError> for PciError {
    fn from(error: BarError) -> Self {
        Self::Bar(error)
    }
}

impl From<MemoryError> for PciError {
    fn from(error: MemoryError) -> Self {
        Self::Memory(error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InterruptKind {
    MsiX,
    Msi,
    /// The function has neither. Its driver must poll, which waiting for an interrupt line with a
    /// short timeout amounts to.
    None,
}

/// One function, which belongs to the driver that has this value.
pub struct PciDevice {
    info: FunctionInfo,
    space: Arc<dyn ConfigSpace>,
}

impl PciDevice {
    /// # Safety
    /// There must be only one value for each function.
    pub(in crate::drivers) unsafe fn new(info: FunctionInfo, space: Arc<dyn ConfigSpace>) -> Self {
        Self { info, space }
    }

    pub fn info(&self) -> &FunctionInfo {
        &self.info
    }

    /// False once the device has been removed or has stopped answering altogether.
    pub fn is_present(&self) -> bool {
        self.space.read_u16(self.info.address, super::config::VENDOR_ID) != NOT_PRESENT
    }

    /// Wakes the function up and lets it answer accesses to its registers. Legacy interrupts are
    /// turned off. Comes before everything else.
    pub fn enable_registers(&self) {
        self.wake_up();
        self.change_command(COMMAND_MEMORY | COMMAND_INTERRUPT_DISABLE, 0);
    }

    /// Going to full power can reset the function, so what the firmware wrote is put back.
    fn wake_up(&self) {
        let address = self.info.address;
        let Some(start) = self.find_capability(POWER_MANAGEMENT, POWER_CONTROL + 2) else { return };
        let control = self.space.read_u16(address, start + POWER_CONTROL);
        if control & POWER_STATE_MASK == 0 {
            return;
        }
        let bar_offset = |index| FIRST_BAR + 4 * u16::from(index);
        let command = self.space.read_u16(address, COMMAND);
        let bars: [u32; bar::BAR_COUNT as usize] =
            core::array::from_fn(|index| self.space.read_u32(address, bar_offset(index as u8)));
        self.space.write_u16(address, start + POWER_CONTROL, control & !POWER_STATE_MASK);
        crate::task::sleep(WAKE_TIME);
        for (index, value) in (0..).zip(bars) {
            self.space.write_u32(address, bar_offset(index), value);
        }
        self.space.write_u16(address, COMMAND, command);
    }

    /// Maps the registers behind a BAR.
    ///
    /// # Safety
    /// The caller must not make the device access memory other than buffers from
    /// [`crate::drivers::dma`] that are still allocated. Two mappings of one BAR must not be used
    /// for the same registers.
    pub unsafe fn map_bar(&self, index: u8) -> Result<MappedRegisters, PciError> {
        let bar = bar::read_memory_bar(&*self.space, self.info.address, index)?;
        // SAFETY: the BAR says that the memory is this function's, which only this value stands
        // for. `map` refuses memory that is RAM, and the caller vouches for DMA.
        Ok(unsafe { MappedRegisters::map(bar.address, bar.byte_length) }?)
    }

    /// Lets the function access memory, which also lets it send interrupts.
    ///
    /// # Safety
    /// The function must have been reset, so that it no longer uses addresses from the firmware.
    pub unsafe fn enable_dma(&self) {
        self.change_command(COMMAND_BUS_MASTER, 0);
    }

    /// Keeps the function from accessing memory and waits until it has finished what it started.
    /// Returns false if it doesn't. Its buffers must then never be freed.
    pub fn stop_dma(&self) -> bool {
        self.change_command(0, COMMAND_BUS_MASTER);
        let address = self.info.address;
        // The answer to this read can't overtake the function's earlier writes to memory.
        let is_stopped = || {
            !self.is_present()
                || self.space.read_u16(address, COMMAND) & COMMAND_BUS_MASTER == 0
                    && !self.has_pending_transactions()
        };
        wait_for(DRAIN_TIME, is_stopped)
    }

    fn has_pending_transactions(&self) -> bool {
        self.find_capability(PCI_EXPRESS, EXPRESS_SIZE).is_some_and(|start| {
            let status = self.space.read_u16(self.info.address, start + EXPRESS_DEVICE_STATUS);
            status & TRANSACTIONS_PENDING != 0
        })
    }

    /// Makes every interrupt of the function arrive at `line`. The driver must enable DMA as well,
    /// because interrupts are writes to memory. A reset of the device may undo this.
    pub fn enable_interrupts(&self, line: &InterruptLine) -> Result<InterruptKind, PciError> {
        let Some(local_apic) = apic::current() else { return Ok(InterruptKind::None) };
        let message = Message::to_local_apic(local_apic.id(), line.vector());
        let space = &*self.space;
        message::disable(space, self.info.address);
        if let Some(table) = message::find_message_table(space, self.info.address) {
            let bar = bar::read_memory_bar(space, self.info.address, table.bar)?;
            if table.offset.checked_add(table.byte_length).is_none_or(|end| end > bar.byte_length) {
                return Err(PciError::MessageTable);
            }
            // SAFETY: as in `map_bar`. Only this module uses the interrupt table, and its entries
            // make the device write to the local APIC only.
            let registers =
                unsafe { MappedRegisters::map(bar.address + table.offset, table.byte_length) }?;
            message::enable_msi_x(space, self.info.address, &table, &registers, message);
            return Ok(InterruptKind::MsiX);
        }
        if message::enable_msi(space, self.info.address, message) {
            Ok(InterruptKind::Msi)
        } else {
            Ok(InterruptKind::None)
        }
    }

    pub fn disable_interrupts(&self) {
        message::disable(&*self.space, self.info.address);
    }

    pub fn capabilities(&self) -> impl Iterator<Item = Capability> {
        capability::capabilities(&*self.space, self.info.address)
    }

    /// Where the first capability of a kind starts, if `byte_length` bytes of it fit.
    pub fn find_capability(&self, id: u8, byte_length: u16) -> Option<u16> {
        capability::find(&*self.space, self.info.address, id, byte_length)
    }

    pub fn read_config_u8(&self, offset: u16) -> u8 {
        self.space.read_u8(self.info.address, offset)
    }

    pub fn read_config_u16(&self, offset: u16) -> u16 {
        self.space.read_u16(self.info.address, offset)
    }

    pub fn read_config_u32(&self, offset: u16) -> u32 {
        self.space.read_u32(self.info.address, offset)
    }

    /// Changes a register that is specific to the device.
    ///
    /// # Safety
    /// This must not move a BAR or make the function access memory that isn't its driver's.
    pub unsafe fn write_config_u32(&self, offset: u16, value: u32) {
        self.space.write_u32(self.info.address, offset, value);
    }

    fn change_command(&self, set: u16, clear: u16) {
        let command = self.space.read_u16(self.info.address, COMMAND);
        self.space.write_u16(self.info.address, COMMAND, command & !clear | set);
    }
}
