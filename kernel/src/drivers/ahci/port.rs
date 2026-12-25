//! A port that runs one command at a time.

use super::command::{AtaCommand, Command};
use super::registers::*;
use crate::drivers::disk::requests::{Event, RequestTarget};
use crate::drivers::dma::{self, DmaBuffer, PAGE_SIZE};
use crate::drivers::registers::Registers;
use alloc::sync::Arc;

/// Where things lie in the port's memory. The adapter wants the first at a multiple of 1 KiB, the
/// second at one of 256 and the third at one of 128.
const LIST_OFFSET: usize = 0;
const RECEIVED_OFFSET: usize = 1024;
const IDENTIFY_TABLE_OFFSET: usize = 2048;
pub const IDENTITY_OFFSET: usize = 3072;
pub const MEMORY_SIZE: usize = PAGE_SIZE;

/// Every command uses the first place in the list, which is the only one that all adapters have.
const FIRST_PLACE: u32 = 1 << 0;
/// The adapter says that a command has succeeded but moved less data than it should. No register
/// has this value.
pub const STATUS_SHORT_TRANSFER: u32 = 0x0100_0000;

struct Active {
    slot: usize,
    command: Command,
}

pub struct Port<R> {
    registers: Arc<R>,
    number: u32,
    memory: DmaBuffer,
    active: Option<Active>,
    /// The link was down since the drive was identified, so it can be another one, or the same
    /// after a loss of power.
    was_link_down: bool,
}

impl<R: Registers> Port<R> {
    /// The port must exist. Its registers belong to this value from now on.
    pub fn new(registers: Arc<R>, number: u32, memory: DmaBuffer) -> Self {
        assert!(registers.contains(port_offset(number), PORT_SIZE));
        Self { registers, number, memory, active: None, was_link_down: false }
    }

    pub fn number(&self) -> u32 {
        self.number
    }

    pub fn memory(&self) -> &DmaBuffer {
        &self.memory
    }

    pub fn into_memory(self) -> DmaBuffer {
        self.memory
    }

    /// Forgets the command under way, because the port has stopped. Returns true if there was one,
    /// which the drive may still be working on.
    pub fn abandon_command(&mut self) -> bool {
        self.active.take().is_some()
    }

    pub fn read(&self, register: u64) -> u32 {
        self.registers.read_u32(port_offset(self.number) + register)
    }

    pub fn write(&self, register: u64, value: u32) {
        self.registers.write_u32(port_offset(self.number) + register, value);
    }

    pub fn link(&self) -> Link {
        Link::from_status(self.read(LINK_STATUS))
    }

    /// Tells the port where its memory is. It must be stopped.
    pub fn set_addresses(&mut self) {
        self.memory.clear(0, MEMORY_SIZE);
        dma::before_handing_over();
        for (register, offset) in [(COMMAND_LIST, LIST_OFFSET), (RECEIVED_FIS, RECEIVED_OFFSET)] {
            let address = self.memory.physical_address(offset);
            self.write(register, address as u32);
            // Reserved and zero if the adapter has only 32 bits, and then so is the address.
            self.write(register + 4, (address >> u32::BITS) as u32);
        }
        self.active = None;
    }

    /// Takes back what the port has reported, first here and then in the register for all ports. In
    /// this order, a later event raises an interrupt again.
    pub fn acknowledge(&mut self) -> u32 {
        let events = self.read(INTERRUPT_STATUS);
        if events != 0 && events != GONE {
            if events & INTERRUPT_LINK_CHANGES != 0 {
                // These events last until what caused them is cleared.
                self.write(LINK_ERROR, LINK_ERROR_CHANGES);
                self.was_link_down = true;
            }
            self.write(INTERRUPT_STATUS, events);
            self.registers.write_u32(PENDING_PORTS, 1 << self.number);
        }
        events
    }

    /// Forgets what has happened on the link. The drive must be identified afterwards.
    pub fn clear_events(&mut self) {
        self.write(LINK_ERROR, u32::MAX);
        self.acknowledge();
        self.was_link_down = false;
    }

    pub fn was_link_down(&self) -> bool {
        self.was_link_down
    }

    pub fn is_drive_busy(&self) -> bool {
        self.read(TASK_FILE) & (TASK_BUSY | TASK_DATA_REQUEST) != 0
    }

    /// True if the same drive waits for the next command, so that it needs no reset.
    pub fn is_ready_for_command(&mut self) -> bool {
        self.acknowledge();
        !self.was_link_down
            && self.active.is_none()
            && self.link() == Link::Active
            && !self.is_drive_busy()
    }

    /// Asks the drive for its identity, which will be in the port's memory.
    pub fn start_identify(&mut self) {
        const NO_SLOT: usize = 0;
        self.memory.clear(IDENTITY_OFFSET, super::identify::IDENTITY_SIZE);
        let data = self.memory.physical_address(IDENTITY_OFFSET);
        let command = Command::build(
            &mut self.memory,
            IDENTIFY_TABLE_OFFSET,
            &AtaCommand::IDENTIFY,
            data,
            super::identify::IDENTITY_SIZE,
        );
        self.start(NO_SLOT, &command);
    }

    /// What an error means for the command in `slot`.
    fn failure(&self, slot: usize, events: u32) -> Event {
        let task_file = self.read(TASK_FILE);
        // The error in the task file can be that of an earlier command unless there is this event.
        if events & INTERRUPT_TASK_FILE == 0 {
            Event::Disturbed { slot, status: events & INTERRUPT_ERRORS }
        } else if task_file & TASK_DAMAGED_TRANSFER != 0 {
            Event::Disturbed { slot, status: task_file & TASK_STATUS_MASK }
        } else {
            Event::Stopped { slot, status: task_file & TASK_STATUS_MASK }
        }
    }
}

impl<R: Registers> RequestTarget for Port<R> {
    type Command = Command;

    /// Native command queuing isn't used, so requests wait in software. An error then always belongs
    /// to one command, and no log has to be read from the drive to find out which.
    fn most_active(&self) -> usize {
        1
    }

    fn start(&mut self, slot: usize, command: &Command) {
        self.active = Some(Active { slot, command: *command });
        self.acknowledge();
        if self.was_link_down {
            // Data for one drive must not go to another. The next poll reports it.
            return;
        }
        command.write_header(&mut self.memory, LIST_OFFSET);
        dma::before_handing_over();
        self.write(COMMAND_ISSUE, FIRST_PLACE);
    }

    fn poll(&mut self) -> Option<Event> {
        let mut events = self.acknowledge();
        if events == GONE {
            return None;
        }
        let has_ended = self.read(COMMAND_ISSUE) & FIRST_PLACE == 0;
        if has_ended {
            // What went wrong before the command ended is reported by now.
            events |= self.acknowledge();
        }
        if self.was_link_down {
            return Some(Event::Reconnected);
        }
        let has_failed = events & INTERRUPT_ERRORS != 0;
        if !has_ended && !has_failed {
            return None;
        }
        let Active { slot, command } = self.active.take()?;
        if has_failed {
            return Some(self.failure(slot, events));
        }
        dma::after_taking_back();
        let is_complete = command.is_complete(&self.memory, LIST_OFFSET);
        let result = if is_complete { Ok(()) } else { Err(STATUS_SHORT_TRANSFER) };
        Some(Event::Finished { slot, result })
    }

    fn is_alive(&self) -> bool {
        self.link() == Link::Active && self.read(COMMAND) & COMMAND_START != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::dma::AddressWidth;
    use crate::drivers::registers::fake::FakeRegisters;

    const PORT: u32 = 2;
    const SLOT: usize = 5;

    /// A port with a write of 1024 bytes under way.
    fn busy_port() -> Port<FakeRegisters> {
        let registers = Arc::new(FakeRegisters::new(0x1100));
        let memory = DmaBuffer::allocate(MEMORY_SIZE, AddressWidth::Bits64).unwrap();
        let mut port = Port::new(registers, PORT, memory);
        port.set_addresses();
        let mut table = DmaBuffer::allocate(PAGE_SIZE, AddressWidth::Bits64).unwrap();
        let ata = AtaCommand::transfer(true, 0, 2);
        let command = Command::build(&mut table, 0, &ata, 0, 1024);
        port.start(SLOT, &command);
        port
    }

    #[test]
    fn a_command_ends_when_its_bit_is_clear_and_all_data_was_moved() {
        for (moved, result) in [(1024_u32, Ok(())), (512, Err(STATUS_SHORT_TRANSFER))] {
            let mut port = busy_port();
            assert_eq!(port.read(COMMAND_LIST), port.memory.physical_address(0) as u32);
            assert_eq!(port.read(COMMAND_ISSUE), 1);
            assert_eq!(port.poll(), None);
            port.memory.write(LIST_OFFSET + 4, moved);
            port.write(COMMAND_ISSUE, 0);
            assert_eq!(port.poll(), Some(Event::Finished { slot: SLOT, result }));
            assert_eq!(port.poll(), None);
        }
    }

    #[test]
    fn errors_stop_the_port() {
        let (drive_error, interface_error) = (1 << 30, 1 << 27);
        let stopped = |status| Event::Stopped { slot: SLOT, status };
        let disturbed = |status| Event::Disturbed { slot: SLOT, status };
        for (events, task_file, expected) in [
            (drive_error, 0x4051, stopped(0x4051)),
            (drive_error, 0x8451, disturbed(0x8451)),
            (interface_error, 0x50, disturbed(interface_error)),
            (interface_error, 0x80, disturbed(interface_error)),
            (interface_error, 0x4051, disturbed(interface_error)),
        ] {
            let mut port = busy_port();
            port.write(INTERRUPT_STATUS, events);
            port.write(TASK_FILE, task_file);
            // Also if the adapter has cleared the bit.
            port.write(COMMAND_ISSUE, 0);
            assert_eq!(port.poll(), Some(expected));
            assert!(!port.abandon_command());
        }
    }

    #[test]
    fn a_port_goes_on_without_a_reset_only_with_the_same_idle_drive() {
        let idle_port = || {
            let mut port = busy_port();
            port.abandon_command();
            port.write(LINK_STATUS, 0x123);
            port
        };
        assert!(idle_port().is_ready_for_command());
        for (register, value) in [
            (INTERRUPT_STATUS, 1 << 6),
            (INTERRUPT_STATUS, 1 << 22),
            (LINK_STATUS, 0),
            (TASK_FILE, 0x80),
        ] {
            let mut port = idle_port();
            port.write(register, value);
            assert!(!port.is_ready_for_command(), "{value:#x} in {register:#x}");
        }
        let mut port = busy_port();
        port.write(LINK_STATUS, 0x123);
        assert!(!port.is_ready_for_command());
    }

    #[test]
    fn the_error_of_an_earlier_command_is_not_taken_for_a_new_one() {
        let mut port = busy_port();
        port.write(TASK_FILE, 0x0441);
        assert_eq!(port.poll(), None);
    }

    #[test]
    fn a_drive_that_was_connected_meanwhile_does_not_confirm_a_write() {
        let connected_and_ready_changed = 1 << 6 | 1 << 22;
        let mut port = busy_port();
        port.write(INTERRUPT_STATUS, connected_and_ready_changed);
        port.memory.write(LIST_OFFSET + 4, 1024_u32);
        port.write(COMMAND_ISSUE, 0);
        let event = port.poll();
        assert!(!matches!(event, Some(Event::Finished { result: Ok(()), .. })), "{event:?}");
    }

    #[test]
    fn a_drive_that_was_connected_while_the_port_was_idle_gets_no_write() {
        let mut port = busy_port();
        port.memory.write(LIST_OFFSET + 4, 1024_u32);
        port.write(COMMAND_ISSUE, 0);
        assert_eq!(port.poll(), Some(Event::Finished { slot: SLOT, result: Ok(()) }));

        port.write(INTERRUPT_STATUS, 1 << 6 | 1 << 22);
        let while_idle = port.poll();
        // The registers of the fake keep what is written, where the adapter would clear it.
        port.write(INTERRUPT_STATUS, 0);
        let mut table = DmaBuffer::allocate(PAGE_SIZE, AddressWidth::Bits64).unwrap();
        let command = Command::build(&mut table, 0, &AtaCommand::transfer(true, 0, 2), 0, 1024);
        port.start(SLOT, &command);
        port.memory.write(LIST_OFFSET + 4, 1024_u32);
        port.write(COMMAND_ISSUE, 0);
        let event = port.poll();
        assert!(
            while_idle.is_some() || !matches!(event, Some(Event::Finished { result: Ok(()), .. })),
            "the change gave {while_idle:?} and the write {event:?}"
        );
    }

    #[test]
    fn an_abandoned_command_never_ends() {
        let mut port = busy_port();
        assert!(port.abandon_command());
        port.write(COMMAND_ISSUE, 0);
        assert_eq!(port.poll(), None);
    }

    #[test]
    fn events_are_acknowledged_for_the_port_alone() {
        let mut port = busy_port();
        port.write(INTERRUPT_STATUS, 0b101);
        assert_eq!(port.acknowledge(), 0b101);
        assert_eq!(port.registers.read_u32(PENDING_PORTS), 1 << PORT);
        assert_eq!(port.read(LINK_ERROR), 0);
        port.write(INTERRUPT_STATUS, 1 << 22);
        port.acknowledge();
        assert_eq!(port.read(LINK_ERROR), 1 << 26 | 1 << 16);
    }

    #[test]
    fn a_port_that_is_gone_reports_nothing_and_is_not_alive() {
        let mut port = busy_port();
        port.write(LINK_STATUS, 0x123);
        port.write(COMMAND, COMMAND_START);
        assert!(port.is_alive());
        for register in (0..PORT_SIZE).step_by(4) {
            port.write(register, GONE);
        }
        assert_eq!(port.poll(), None);
        assert!(!port.is_alive());
    }
}
