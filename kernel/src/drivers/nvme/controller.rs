//! One controller with its admin queues and one pair of I/O queues.

use super::command::{Command, Identify};
use super::identify::{ControllerIdentity, Namespace, NamespaceError, parse_namespace_list};
use super::queue::{Identifiers, QueuePair};
use super::registers::*;
use crate::drivers::disk::queue::DiskHardware;
use crate::drivers::disk::requests::{Event, MOST_SLOTS, Recovery, RequestTarget};
use crate::drivers::dma::{self, AddressWidth, DmaBuffer, PAGE_SIZE};
use crate::drivers::error::DriverError;
use crate::drivers::pci::PciDevice;
use crate::drivers::registers::{MappedRegisters, Registers};
use crate::drivers::wait::wait_for;
use alloc::vec::Vec;
use core::time::Duration;

const ADMIN_QUEUE: u16 = 0;
const IO_QUEUE: u16 = 1;
/// The specification has no limit for these commands. A disk may have to wake up for them.
const ADMIN_TIME_LIMIT: Duration = Duration::from_secs(10);
/// Only one admin command is under way at a time.
const ADMIN_IDENTIFIER: u16 = 1;

pub struct Controller {
    pci: PciDevice,
    registers: MappedRegisters,
    ready_time_limit: Duration,
    admin: QueuePair,
    io: QueuePair,
    /// Where the controller writes what it says about itself.
    page: DmaBuffer,
    identifiers: Identifiers,
}

/// What a controller needs besides its PCI function.
struct Parts {
    registers: MappedRegisters,
    ready_time_limit: Duration,
    admin: QueuePair,
    io: QueuePair,
    page: DmaBuffer,
}

impl Controller {
    /// Stops the controller, which the firmware may have used, and allocates memory for it.
    pub fn new(pci: PciDevice) -> Result<Self, DriverError> {
        match Self::take_over(&pci) {
            Ok(Parts { registers, ready_time_limit, admin, io, page }) => {
                let identifiers = Identifiers::default();
                Ok(Self { pci, registers, ready_time_limit, admin, io, page, identifiers })
            }
            Err(error) => {
                pci.stop_dma();
                Err(error)
            }
        }
    }

    fn take_over(pci: &PciDevice) -> Result<Parts, DriverError> {
        pci.enable_registers();
        // SAFETY: this module gives the controller only addresses in buffers that are released, if
        // at all, after it has been stopped. The BAR is mapped once.
        let registers = unsafe { pci.map_bar(0) }?;
        if !registers.contains(0, DOORBELLS) {
            return Err(DriverError::Invalid("the registers are too few"));
        }
        if registers.read_u32(STATUS) == GONE {
            return Err(DriverError::Failed("the registers don't answer"));
        }
        let capabilities = Capabilities(registers.read_u64(CAPABILITIES));
        check_capabilities(capabilities, &registers)?;
        let ready_timeouts =
            if capabilities.has_ready_timeouts() { registers.read_u32(READY_TIMEOUTS) } else { 0 };
        let ready_time_limit = capabilities.ready_time_limit(ready_timeouts);
        disable(&registers, ready_time_limit)?;

        // What was allocated before one of these fails is lost, but no disk works without memory.
        let admin = QueuePair::allocate(ADMIN_QUEUE, capabilities)?;
        let io = QueuePair::allocate(IO_QUEUE, capabilities)?;
        let page = DmaBuffer::allocate(PAGE_SIZE, AddressWidth::Bits64)?;
        // SAFETY: the controller has been reset by disabling it.
        unsafe { pci.enable_dma() };
        Ok(Parts { registers, ready_time_limit, admin, io, page })
    }

    pub fn pci(&self) -> &PciDevice {
        &self.pci
    }

    /// Resets the controller and creates its queues.
    pub fn start(&mut self) -> Result<(), DriverError> {
        disable(&self.registers, self.ready_time_limit)?;
        self.admin.clear();
        self.io.clear();
        self.identifiers.clear();

        let last_entry = self.admin.entries() as u32 - 1;
        self.registers.write_u32(ADMIN_QUEUE_ATTRIBUTES, last_entry << 16 | last_entry);
        self.registers.write_u64(ADMIN_SUBMISSION_QUEUE, self.admin.submission_address());
        self.registers.write_u64(ADMIN_COMPLETION_QUEUE, self.admin.completion_address());
        dma::before_handing_over();
        self.registers.write_u32(CONFIGURATION, CONFIGURATION_FOR_USE);
        wait_for_ready(&self.registers, true, self.ready_time_limit)?;

        self.run_admin(&Command::request_one_queue_pair())
            .map_err(|_| DriverError::Failed("asking for an I/O queue"))?;
        let entries = self.io.entries();
        let completion =
            Command::create_completion_queue(IO_QUEUE, entries, self.io.completion_address());
        self.run_admin(&completion)
            .map_err(|_| DriverError::Failed("creating a completion queue"))?;
        let submission =
            Command::create_submission_queue(IO_QUEUE, entries, self.io.submission_address());
        self.run_admin(&submission).map_err(|_| DriverError::Failed("creating a submission queue"))
    }

    fn run_admin(&mut self, command: &Command) -> Result<(), DriverError> {
        self.admin.push(&self.registers, command, ADMIN_IDENTIFIER);
        let mut completion = None;
        wait_for(ADMIN_TIME_LIMIT, || {
            completion = self.admin.pop(&self.registers);
            completion.is_some()
        });
        match completion {
            None => Err(DriverError::TimedOut("an admin command")),
            Some(completion) if completion.identifier != ADMIN_IDENTIFIER => {
                Err(DriverError::Invalid("an answer to another admin command"))
            }
            Some(completion) => {
                completion.result.map_err(|_| DriverError::Failed("an admin command"))
            }
        }
    }

    fn identify(&mut self, what: Identify) -> Result<(), DriverError> {
        self.page.clear(0, PAGE_SIZE);
        self.run_admin(&Command::identify(what, self.page.physical_address(0)))
    }

    pub fn identity(&mut self) -> Result<ControllerIdentity, DriverError> {
        self.identify(Identify::Controller)?;
        let capabilities = Capabilities(self.registers.read_u64(CAPABILITIES));
        Ok(ControllerIdentity::parse(&self.page, capabilities.smallest_page_size()))
    }

    /// Returns the identifiers that may belong to active namespaces, no more than `most`.
    pub fn namespaces(
        &mut self,
        namespace_count: u32,
        most: usize,
    ) -> Result<Vec<u32>, DriverError> {
        match self.identify(Identify::ActiveNamespaces) {
            Ok(()) => {
                let mut namespaces = parse_namespace_list(&self.page, namespace_count);
                namespaces.truncate(most);
                Ok(namespaces)
            }
            // Controllers from before version 1.1 don't have the list.
            Err(DriverError::Failed(_)) => Ok((1..=namespace_count).take(most).collect()),
            Err(error) => Err(error),
        }
    }

    pub fn namespace(&mut self, id: u32) -> Result<Result<Namespace, NamespaceError>, DriverError> {
        self.identify(Identify::Namespace(id))?;
        Ok(Namespace::parse(&self.page))
    }

    /// Stops the device for good and frees its memory if it has really stopped.
    pub fn shut_down(self) {
        if self.pci.stop_dma() {
            for buffer in [self.admin.into_memory(), self.io.into_memory(), self.page] {
                // SAFETY: the device doesn't access memory any more.
                unsafe { buffer.release() };
            }
        }
    }

    /// How many commands fit into the I/O queues.
    pub fn slot_count(&self) -> usize {
        MOST_SLOTS.min(self.io.entries() - 1)
    }
}

fn check_capabilities(
    capabilities: Capabilities,
    registers: &MappedRegisters,
) -> Result<(), DriverError> {
    if !capabilities.has_nvm_command_set() {
        return Err(DriverError::Unsupported("a controller without the NVM command set"));
    }
    if capabilities.smallest_page_size() > PAGE_SIZE {
        return Err(DriverError::Unsupported("a controller without 4 KiB pages"));
    }
    if capabilities.most_queue_entries() < 2 {
        return Err(DriverError::Invalid("the size of its queues"));
    }
    if !registers.contains(capabilities.completion_doorbell(IO_QUEUE), size_of::<u32>() as u64) {
        return Err(DriverError::Invalid("the doorbells are outside the registers"));
    }
    Ok(())
}

/// Leaves the controller disabled and ready to be enabled. It doesn't access memory any more.
fn disable(registers: &MappedRegisters, time_limit: Duration) -> Result<(), DriverError> {
    let configuration = registers.read_u32(CONFIGURATION);
    if configuration == GONE {
        return Err(DriverError::Failed("the registers don't answer"));
    }
    if configuration & CONFIGURATION_ENABLE != 0 {
        // A controller that is just becoming ready must not be disabled before it is. One that has
        // failed never becomes ready, so the result makes no difference.
        wait_for(time_limit, || registers.read_u32(STATUS) & (STATUS_READY | STATUS_FATAL) != 0);
        registers.write_u32(CONFIGURATION, configuration & !CONFIGURATION_ENABLE);
    }
    wait_for_ready(registers, false, time_limit)
}

fn wait_for_ready(
    registers: &MappedRegisters,
    is_ready: bool,
    time_limit: Duration,
) -> Result<(), DriverError> {
    let mut status = 0;
    // A fatal error stays until the controller is disabled, so it only matters on the way up.
    let has_failed = |status| status == GONE || is_ready && status & STATUS_FATAL != 0;
    let has_changed = wait_for(time_limit, || {
        status = registers.read_u32(STATUS);
        has_failed(status) || (status & STATUS_READY != 0) == is_ready
    });
    if has_failed(status) {
        Err(DriverError::Failed("the controller reports a fatal error"))
    } else if has_changed {
        Ok(())
    } else if is_ready {
        Err(DriverError::TimedOut("the controller doesn't become ready"))
    } else {
        Err(DriverError::TimedOut("the controller doesn't stop"))
    }
}

impl RequestTarget for Controller {
    type Command = Command;

    fn most_active(&self) -> usize {
        self.slot_count()
    }

    fn start(&mut self, slot: usize, command: &Command) {
        let identifier = self.identifiers.assign(slot);
        self.io.push(&self.registers, command, identifier);
    }

    fn poll(&mut self) -> Option<Event> {
        let completion = self.io.pop(&self.registers)?;
        Some(match self.identifiers.retire(completion.identifier) {
            Some(slot) => Event::Finished { slot, result: completion.result },
            None => Event::Stray(completion.identifier.into()),
        })
    }

    fn is_alive(&self) -> bool {
        let status = self.registers.read_u32(STATUS);
        status != GONE && status & (STATUS_READY | STATUS_FATAL) == STATUS_READY
    }
}

impl DiskHardware for Controller {
    fn recover(&mut self) -> Result<Recovery, DriverError> {
        let result = self.start().map(|()| Recovery::Reset);
        if result.is_err() {
            // Whether it stops makes no difference, because the memory of a failed disk is never
            // used again.
            self.pci.stop_dma();
        }
        result
    }
}
