//! Disks with an NVM Express controller.

pub mod command;
pub mod identify;
pub mod queue;
pub mod registers;

#[cfg(target_os = "none")]
mod controller;
#[cfg(target_os = "none")]
pub use kernel_driver::attach;

use crate::drivers::pci::{Class, FunctionInfo};

const CLASS: Class = Class { base: 0x01, sub: 0x08, interface: 0x02 };

pub fn matches(function: &FunctionInfo) -> bool {
    function.class == CLASS
}

#[cfg(target_os = "none")]
mod kernel_driver {
    use super::command::Command;
    use super::controller::Controller;
    use super::identify::{ControllerIdentity, Namespace, NamespaceError};
    use crate::drivers::block::BlockDeviceInfo;
    use crate::drivers::disk::device::{CommandSet, Direction, Disk};
    use crate::drivers::disk::queue::{RequestQueue, check_interrupts};
    use crate::drivers::disk::slot::{Slot, allocate_slots};
    use crate::drivers::dma::AddressWidth;
    use crate::drivers::error::DriverError;
    use crate::drivers::pci::PciDevice;
    use crate::interrupts::InterruptLine;
    use crate::warning;
    use alloc::format;
    use alloc::sync::Arc;
    use alloc::vec::Vec;
    use core::sync::atomic::{AtomicU32, Ordering};

    /// More than any laptop's disk has.
    const MOST_NAMESPACES: usize = 16;
    static CONTROLLER_COUNT: AtomicU32 = AtomicU32::new(0);

    pub fn attach(device: PciDevice) -> Result<(), DriverError> {
        let line = InterruptLine::allocate().ok_or(DriverError::NoInterruptLine)?;
        let name = format!("nvme{}", CONTROLLER_COUNT.fetch_add(1, Ordering::Relaxed));
        let mut controller = Controller::new(device)?;
        let (identity, namespaces, slots) = match prepare(&mut controller, &name, line) {
            Ok(found) => found,
            Err(error) => {
                controller.shut_down();
                return Err(error);
            }
        };
        let queue = Arc::new(RequestQueue::new(name.clone(), controller, slots, line));
        for (id, Namespace { sector_size, sector_count }) in namespaces {
            let info = BlockDeviceInfo {
                name: format!("{name}n{id}"),
                model: identity.model.clone(),
                serial_number: identity.serial_number.clone(),
                sector_size,
                sector_count,
            };
            let commands = NamespaceCommands {
                id,
                sector_size: sector_size.bytes(),
                has_volatile_cache: identity.has_volatile_cache,
            };
            let most_bytes = identity.most_bytes.unwrap_or(usize::MAX);
            Disk::register(info, queue.clone(), commands, most_bytes);
        }
        Ok(())
    }

    type Prepared = (ControllerIdentity, Vec<(u32, Namespace)>, Vec<Slot>);

    fn prepare(
        controller: &mut Controller,
        name: &str,
        line: &'static InterruptLine,
    ) -> Result<Prepared, DriverError> {
        let kind = controller.pci().enable_interrupts(line)?;
        let count_before = line.count();
        controller.start()?;
        check_interrupts(name, kind, line, count_before);
        let identity = controller.identity()?;
        if !identity.does_io {
            return Err(DriverError::Unsupported("a controller without disks"));
        }
        let mut namespaces = Vec::new();
        for id in controller.namespaces(identity.namespace_count, MOST_NAMESPACES)? {
            let namespace = match controller.namespace(id) {
                Err(DriverError::Failed(reason)) => {
                    warning!("{name}n{id} is not used: failed: {reason}");
                    continue;
                }
                answer => answer?,
            };
            match namespace {
                Ok(namespace) => namespaces.push((id, namespace)),
                Err(NamespaceError::Inactive) => {}
                Err(NamespaceError::Unusable(reason)) => {
                    warning!("{name}n{id} is not used: not supported: {reason}");
                }
            }
        }
        if namespaces.is_empty() {
            return Err(DriverError::Unsupported("a controller without a usable namespace"));
        }
        let slots = allocate_slots(controller.slot_count(), AddressWidth::Bits64)?;
        Ok((identity, namespaces, slots))
    }

    struct NamespaceCommands {
        id: u32,
        sector_size: usize,
        has_volatile_cache: bool,
    }

    impl CommandSet<Controller> for NamespaceCommands {
        fn transfer(
            &self,
            slot: &mut Slot,
            direction: Direction,
            first_sector: u64,
            byte_length: usize,
        ) -> Command {
            let sector_count = (byte_length / self.sector_size) as u32;
            let is_write = direction == Direction::Write;
            Command::transfer(slot, is_write, self.id, first_sector, sector_count, byte_length)
        }

        fn flush(&self, _slot: &mut Slot) -> Option<Command> {
            self.has_volatile_cache.then(|| Command::flush(self.id))
        }
    }
}
