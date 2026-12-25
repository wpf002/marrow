//! A submission queue with its completion queue.

use super::command::{COMMAND_SIZE, Command};
use super::registers::Capabilities;
use crate::drivers::disk::requests::MOST_SLOTS;
use crate::drivers::dma::{self, AddressWidth, DmaBuffer, OutOfDmaMemory, PAGE_SIZE};
use crate::drivers::registers::Registers;

/// What fits into one page of commands.
const MOST_ENTRIES: usize = PAGE_SIZE / COMMAND_SIZE;
const COMPLETION_SIZE: usize = 16;
/// The commands take the first page, the completions the second.
const COMPLETIONS_OFFSET: usize = PAGE_SIZE;
/// Offset in a completion of the double word with the command's identifier, the phase and the status.
const COMPLETION_END: usize = 12;
const PHASE: u32 = 1 << 16;
const STATUS_SHIFT: u32 = 17;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Completion {
    pub identifier: u16,
    pub result: Result<(), u32>,
}

pub struct QueuePair {
    memory: DmaBuffer,
    entries: usize,
    submission_doorbell: u64,
    completion_doorbell: u64,
    submission_tail: usize,
    completion_head: usize,
    /// What the phase bit of the next new completion is.
    phase: bool,
}

impl QueuePair {
    pub fn allocate(number: u16, capabilities: Capabilities) -> Result<Self, OutOfDmaMemory> {
        let entries = MOST_ENTRIES.min(capabilities.most_queue_entries());
        Ok(Self {
            memory: DmaBuffer::allocate(2 * PAGE_SIZE, AddressWidth::Bits64)?,
            entries,
            submission_doorbell: capabilities.submission_doorbell(number),
            completion_doorbell: capabilities.completion_doorbell(number),
            submission_tail: 0,
            completion_head: 0,
            phase: true,
        })
    }

    pub fn into_memory(self) -> DmaBuffer {
        self.memory
    }

    /// Both queues have as many. One of them always stays free.
    pub fn entries(&self) -> usize {
        self.entries
    }

    pub fn submission_address(&self) -> u64 {
        self.memory.physical_address(0)
    }

    pub fn completion_address(&self) -> u64 {
        self.memory.physical_address(COMPLETIONS_OFFSET)
    }

    /// Makes the queues as new. The controller must have been reset.
    pub fn clear(&mut self) {
        self.memory.clear(0, self.memory.byte_length());
        self.submission_tail = 0;
        self.completion_head = 0;
        self.phase = true;
    }

    /// Fewer commands than [`Self::entries`] must be under way, with this one.
    pub fn push(&mut self, registers: &impl Registers, command: &Command, identifier: u16) {
        let offset = self.submission_tail * COMMAND_SIZE;
        for (index, dword) in command.dwords(identifier).into_iter().enumerate() {
            self.memory.write(offset + index * size_of::<u32>(), dword);
        }
        self.submission_tail = (self.submission_tail + 1) % self.entries;
        dma::before_handing_over();
        registers.write_u32(self.submission_doorbell, self.submission_tail as u32);
    }

    /// Takes the next completion, if there is a new one.
    pub fn pop(&mut self, registers: &impl Registers) -> Option<Completion> {
        let offset = COMPLETIONS_OFFSET + self.completion_head * COMPLETION_SIZE;
        let end: u32 = self.memory.read(offset + COMPLETION_END);
        if (end & PHASE != 0) != self.phase {
            return None;
        }
        // The command's data was written before the completion.
        dma::after_taking_back();
        self.completion_head += 1;
        if self.completion_head == self.entries {
            self.completion_head = 0;
            self.phase = !self.phase;
        }
        registers.write_u32(self.completion_doorbell, self.completion_head as u32);
        let status = end >> STATUS_SHIFT;
        let result = if status == 0 { Ok(()) } else { Err(status) };
        Some(Completion { identifier: end as u16, result })
    }
}

/// The identifiers of the commands under way. Each use of a slot gets another one, so that a late or
/// repeated completion isn't taken for that of the next command.
#[derive(Default)]
pub struct Identifiers {
    active: [Option<u16>; MOST_SLOTS],
    generation: u16,
}

impl Identifiers {
    const SLOT_BITS: u32 = 8;
    /// Leaves out the highest bit, because the identifier with all bits set is reserved.
    const GENERATIONS: u16 = 1 << 7;

    pub fn assign(&mut self, slot: usize) -> u16 {
        self.generation = (self.generation + 1) % Self::GENERATIONS;
        let identifier = self.generation << Self::SLOT_BITS | slot as u16;
        self.active[slot] = Some(identifier);
        identifier
    }

    /// Returns the slot of a command that is under way, which it then isn't any more.
    pub fn retire(&mut self, identifier: u16) -> Option<usize> {
        let slot = self.active.iter().position(|active| *active == Some(identifier))?;
        self.active[slot] = None;
        Some(slot)
    }

    pub fn clear(&mut self) {
        self.active = [None; MOST_SLOTS];
    }
}

#[cfg(test)]
mod tests {
    use super::super::registers::DOORBELLS;
    use super::*;
    use crate::drivers::registers::fake::FakeRegisters;

    const ONE_QUEUE: u16 = 1;

    fn queue(entries: u64) -> (QueuePair, FakeRegisters) {
        let queue = QueuePair::allocate(ONE_QUEUE, Capabilities(entries - 1)).unwrap();
        (queue, FakeRegisters::new(DOORBELLS as usize + 0x20))
    }

    /// Does what the controller does.
    fn complete(queue: &mut QueuePair, index: usize, identifier: u16, phase: bool, status: u32) {
        let end = status << 17 | u32::from(phase) << 16 | u32::from(identifier);
        queue.memory.write(COMPLETIONS_OFFSET + index * 16 + 12, end);
    }

    #[test]
    fn commands_go_round_and_ring_the_doorbell() {
        let (mut queue, registers) = queue(3);
        for (identifier, expected_tail) in [(10, 1), (11, 2), (12, 0), (13, 1)] {
            queue.push(&registers, &Command::flush(9), identifier);
            assert_eq!(registers.read_u32(DOORBELLS + 8), expected_tail);
        }
        assert_eq!(queue.memory.read::<u32>(0), 13 << 16);
        assert_eq!(queue.memory.read::<u32>(4), 9);
        assert_eq!(queue.memory.read::<u32>(2 * 64), 12 << 16);
    }

    #[test]
    fn completions_are_new_by_their_phase() {
        let (mut queue, registers) = queue(2);
        assert_eq!(queue.pop(&registers), None);
        complete(&mut queue, 0, 7, true, 0);
        assert_eq!(queue.pop(&registers), Some(Completion { identifier: 7, result: Ok(()) }));
        assert_eq!(registers.read_u32(DOORBELLS + 12), 1);
        assert_eq!(queue.pop(&registers), None);
        complete(&mut queue, 1, 8, true, 0x4281);
        let failed = Completion { identifier: 8, result: Err(0x4281) };
        assert_eq!(queue.pop(&registers), Some(failed));
        assert_eq!(registers.read_u32(DOORBELLS + 12), 0);
        assert_eq!(queue.pop(&registers), None, "the entry is from the last round");
        complete(&mut queue, 0, 9, false, 0);
        assert_eq!(queue.pop(&registers).map(|completion| completion.identifier), Some(9));
        queue.clear();
        assert_eq!(queue.pop(&registers), None);
        complete(&mut queue, 0, 1, true, 0);
        assert!(queue.pop(&registers).is_some());
    }

    #[test]
    fn a_queue_has_no_more_entries_than_the_controller_allows() {
        assert_eq!(queue(65536).0.entries(), 64);
        assert_eq!(queue(5).0.entries(), 5);
    }

    #[test]
    fn identifiers_belong_to_one_use_of_a_slot() {
        let mut identifiers = Identifiers::default();
        let first = identifiers.assign(3);
        let other = identifiers.assign(4);
        assert_eq!(identifiers.retire(first), Some(3));
        assert_eq!(identifiers.retire(first), None);
        let second = identifiers.assign(3);
        assert_ne!(first, second);
        assert_eq!(identifiers.retire(first), None);
        assert_eq!(identifiers.retire(u16::MAX), None);
        assert_eq!(identifiers.retire(other), Some(4));
        for _ in 0..1000 {
            assert_ne!(identifiers.assign(15), u16::MAX);
        }
        identifiers.clear();
        assert_eq!(identifiers.retire(second), None);
    }
}
