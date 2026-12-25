//! Disks on a serial ATA adapter with the Advanced Host Controller Interface.

pub mod command;
pub mod identify;
pub mod port;
pub mod registers;

#[cfg(target_os = "none")]
mod bring_up;
#[cfg(target_os = "none")]
pub use kernel_driver::attach;

use crate::drivers::pci::{Class, FunctionInfo};

/// Adapters in IDE or RAID mode have another class.
const CLASS: Class = Class { base: 0x01, sub: 0x06, interface: 0x01 };

pub fn matches(function: &FunctionInfo) -> bool {
    function.class == CLASS
}

#[cfg(target_os = "none")]
mod kernel_driver {
    use super::bring_up::{
        DETECTION_TIME_LIMIT, DRIVE_TIME_LIMIT, DrivePort, IDENTIFY_TIME_LIMIT, reset_adapter,
    };
    use super::command::{AtaCommand, Command};
    use super::identify::DriveIdentity;
    use super::port::{MEMORY_SIZE, Port};
    use super::registers::*;
    use crate::drivers::DriverError;
    use crate::drivers::block::BlockDeviceInfo;
    use crate::drivers::disk::device::{CommandSet, Direction, Disk};
    use crate::drivers::disk::queue::{RequestQueue, check_interrupts};
    use crate::drivers::disk::slot::{DATA_SIZE, Slot, allocate_slots};
    use crate::drivers::dma::{AddressWidth, DmaBuffer};
    use crate::drivers::pci::{InterruptKind, PciDevice};
    use crate::drivers::registers::{MappedRegisters, Registers};
    use crate::drivers::wait::wait_for;
    use crate::interrupts::InterruptLine;
    use crate::log::{self, Level};
    use crate::time::{self, Instant};
    use crate::warning;
    use alloc::format;
    use alloc::string::String;
    use alloc::sync::Arc;
    use alloc::vec::Vec;
    use core::sync::atomic::{AtomicU32, Ordering};
    use core::time::Duration;

    const REGISTERS_BAR: u8 = 5;
    /// The drive works on one command at a time. The others are prepared meanwhile.
    const SLOT_COUNT: usize = 4;
    static DISK_COUNT: AtomicU32 = AtomicU32::new(0);

    /// For a drive whose turn comes after the common time has passed.
    const LEAST_IDENTIFY_TIME: Duration = Duration::from_secs(2);

    /// What all ports of an adapter share.
    struct Adapter {
        line: &'static InterruptLine,
        interrupts: InterruptKind,
        width: AddressWidth,
        /// When the drives began to start up.
        start: Instant,
    }

    impl Adapter {
        /// All drives start up at the same time, so they share one time limit.
        fn remaining(&self, time_limit: Duration) -> Duration {
            time_limit.saturating_sub(time::now().duration_since(self.start))
        }
    }

    pub fn attach(device: PciDevice) -> Result<(), DriverError> {
        let line = InterruptLine::allocate().ok_or(DriverError::NoInterruptLine)?;
        device.enable_registers();
        // SAFETY: this module gives the adapter only addresses in buffers that are released, if at
        // all, after the port that knows them has stopped. The BAR is mapped once.
        let registers = Arc::new(unsafe { device.map_bar(REGISTERS_BAR) }?);
        if !registers.contains(0, PORTS) {
            return Err(DriverError::Invalid("the registers are too few"));
        }
        reset_adapter(&registers)?;
        // SAFETY: the adapter has just been reset.
        unsafe { device.enable_dma() };
        let interrupts = device.enable_interrupts(line)?;
        let has_64_bits = registers.read_u32(CAPABILITIES) & CAPABILITY_64_BIT_ADDRESSES != 0;
        let width = if has_64_bits { AddressWidth::Bits64 } else { AddressWidth::Bits32 };
        let ports = prepare_ports(&registers, width)?;
        registers.write_u32(GLOBAL_CONTROL, CONTROL_AHCI | CONTROL_INTERRUPTS);
        let adapter = Adapter { line, interrupts, width, start: time::now() };
        detect_drives(&ports);
        for port in ports {
            let name = format!("SATA port {}", port.number());
            if let Err(error) = attach_drive(port, &name, &adapter) {
                warning!("{name}: {error}");
            }
        }
        Ok(())
    }

    fn prepare_ports(
        registers: &Arc<MappedRegisters>,
        width: AddressWidth,
    ) -> Result<Vec<Port<MappedRegisters>>, DriverError> {
        let implemented = registers.read_u32(IMPLEMENTED_PORTS);
        let mut ports = Vec::new();
        for number in existing_ports(implemented, registers.byte_length()) {
            let memory = DmaBuffer::allocate(MEMORY_SIZE, width)?;
            let mut port = Port::new(registers.clone(), number, memory);
            match port.prepare() {
                Ok(()) => ports.push(port),
                Err(error) => warning!("SATA port {number}: {error}"),
            }
        }
        Ok(ports)
    }

    /// Gives every drive the time to show up. All ports wait together, because most are empty. The
    /// link of those without a working one is reset once.
    fn detect_drives(ports: &[Port<MappedRegisters>]) {
        let are_active = || ports.iter().all(|port| port.link() == Link::Active);
        if !wait_for(DETECTION_TIME_LIMIT, are_active) {
            let silent = || ports.iter().filter(|port| port.link() != Link::Active);
            silent().for_each(Port::reset_link);
            wait_for(DETECTION_TIME_LIMIT, are_active);
        }
    }

    fn attach_drive(
        mut port: Port<MappedRegisters>,
        name: &str,
        adapter: &Adapter,
    ) -> Result<(), DriverError> {
        if port.link() == Link::Empty {
            release(port);
            return Ok(());
        }
        let kind = match port.wait_for_drive(adapter.remaining(DRIVE_TIME_LIMIT)) {
            Ok(kind) => kind,
            Err(error) => {
                release(port);
                return Err(error);
            }
        };
        if let DriveKind::Unknown(_) = kind {
            release(port);
            return Err(DriverError::Invalid("the signature of a drive"));
        }
        if kind != DriveKind::Ata {
            log::write_to_serial(Level::Info, format_args!("{name}: {kind:?} is not used"));
            release(port);
            return Ok(());
        }
        attach_disk(port, name, adapter)
    }

    fn attach_disk(
        mut port: Port<MappedRegisters>,
        name: &str,
        adapter: &Adapter,
    ) -> Result<(), DriverError> {
        let Adapter { line, interrupts, width, .. } = *adapter;
        let time_limit =
            adapter.remaining(DRIVE_TIME_LIMIT + IDENTIFY_TIME_LIMIT).max(LEAST_IDENTIFY_TIME);
        let count_before = line.count();
        port.start_commands();
        let mut answer = port.identify(time_limit);
        if port.was_link_down() {
            answer = port.reset_and_identify();
        }
        let prepared = answer.and_then(|identity| {
            check_interrupts(name, interrupts, line, count_before);
            Ok((identity, allocate_slots(SLOT_COUNT, width)?))
        });
        let (identity, slots) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                release(port);
                return Err(error);
            }
        };
        let info = describe(&identity);
        let commands = DriveCommands {
            sector_size: identity.sector_size.bytes(),
            needs_flush: identity.needs_flush,
        };
        let hardware = DrivePort { port, identity };
        let queue = Arc::new(RequestQueue::new(info.name.clone(), hardware, slots, line));
        Disk::register(info, queue, commands, DATA_SIZE);
        Ok(())
    }

    fn describe(identity: &DriveIdentity) -> BlockDeviceInfo {
        let name: String = format!("sata{}", DISK_COUNT.fetch_add(1, Ordering::Relaxed));
        BlockDeviceInfo {
            name,
            model: identity.model.clone(),
            serial_number: identity.serial_number.clone(),
            sector_size: identity.sector_size,
            sector_count: identity.sector_count,
        }
    }

    /// Gives up a port and frees its memory if it has stopped.
    fn release(port: Port<MappedRegisters>) {
        if port.stop().is_ok() {
            // SAFETY: the port doesn't access memory any more.
            unsafe { port.into_memory().release() };
        }
    }

    struct DriveCommands {
        sector_size: usize,
        needs_flush: bool,
    }

    impl CommandSet<DrivePort> for DriveCommands {
        fn transfer(
            &self,
            slot: &mut Slot,
            direction: Direction,
            first_sector: u64,
            byte_length: usize,
        ) -> Command {
            let sector_count = (byte_length / self.sector_size) as u16;
            let is_write = direction == Direction::Write;
            let command = AtaCommand::transfer(is_write, first_sector, sector_count);
            let data = slot.data_address();
            Command::build(&mut slot.buffer, 0, &command, data, byte_length)
        }

        fn flush(&self, slot: &mut Slot) -> Option<Command> {
            self.needs_flush.then(|| Command::build(&mut slot.buffer, 0, &AtaCommand::FLUSH, 0, 0))
        }
    }
}
