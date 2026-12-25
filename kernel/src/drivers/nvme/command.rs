//! Commands, as they lie in a submission queue.

use crate::drivers::disk::slot::Slot;
use crate::drivers::dma::PAGE_SIZE;

pub const COMMAND_SIZE: usize = 64;
const DWORD_COUNT: usize = COMMAND_SIZE / 4;
const IDENTIFIER_SHIFT: u32 = 16;
const NAMESPACE: usize = 1;
const FIRST_POINTER: usize = 6;
const SECOND_POINTER: usize = 8;

const FLUSH: u32 = 0x00;
const WRITE: u32 = 0x01;
const READ: u32 = 0x02;

const CREATE_SUBMISSION_QUEUE: u32 = 0x01;
const CREATE_COMPLETION_QUEUE: u32 = 0x05;
const IDENTIFY: u32 = 0x06;
const SET_FEATURES: u32 = 0x09;

const FEATURE_NUMBER_OF_QUEUES: u32 = 0x07;
const PHYSICALLY_CONTIGUOUS: u32 = 1 << 0;
const INTERRUPTS_ENABLED: u32 = 1 << 1;

/// What an identify command asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Identify {
    Namespace(u32),
    Controller,
    /// The identifiers of the first active namespaces.
    ActiveNamespaces,
}

/// A command without its identifier, which the queue adds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Command([u32; DWORD_COUNT]);

impl Command {
    fn new(opcode: u32, namespace: u32) -> Self {
        let mut dwords = [0; DWORD_COUNT];
        dwords[0] = opcode;
        dwords[NAMESPACE] = namespace;
        Self(dwords)
    }

    fn with_address(mut self, index: usize, address: u64) -> Self {
        self.0[index] = address as u32;
        self.0[index + 1] = (address >> u32::BITS) as u32;
        self
    }

    fn with(mut self, index: usize, value: u32) -> Self {
        self.0[index] = value;
        self
    }

    /// The answer is one page at `target`.
    pub fn identify(what: Identify, target: u64) -> Self {
        let (structure, namespace) = match what {
            Identify::Namespace(id) => (0, id),
            Identify::Controller => (1, 0),
            Identify::ActiveNamespaces => (2, 0),
        };
        Self::new(IDENTIFY, namespace).with_address(FIRST_POINTER, target).with(10, structure)
    }

    /// Asks for one submission and one completion queue besides the admin queues.
    pub fn request_one_queue_pair() -> Self {
        // Both counts are one less than what is asked for.
        Self::new(SET_FEATURES, 0).with(10, FEATURE_NUMBER_OF_QUEUES).with(11, 0)
    }

    /// The queue uses the first interrupt.
    pub fn create_completion_queue(queue: u16, entries: usize, address: u64) -> Self {
        Self::new(CREATE_COMPLETION_QUEUE, 0)
            .with_address(FIRST_POINTER, address)
            .with(10, (entries as u32 - 1) << 16 | u32::from(queue))
            .with(11, INTERRUPTS_ENABLED | PHYSICALLY_CONTIGUOUS)
    }

    /// Its commands are answered in the completion queue of the same number.
    pub fn create_submission_queue(queue: u16, entries: usize, address: u64) -> Self {
        Self::new(CREATE_SUBMISSION_QUEUE, 0)
            .with_address(FIRST_POINTER, address)
            .with(10, (entries as u32 - 1) << 16 | u32::from(queue))
            .with(11, u32::from(queue) << 16 | PHYSICALLY_CONTIGUOUS)
    }

    pub fn flush(namespace: u32) -> Self {
        Self::new(FLUSH, namespace)
    }

    /// Moves `byte_length` bytes, which are `sector_count` sectors, from or to the data of `slot`.
    pub fn transfer(
        slot: &mut Slot,
        is_write: bool,
        namespace: u32,
        first_sector: u64,
        sector_count: u32,
        byte_length: usize,
    ) -> Self {
        let (first, second) = describe_pages(slot, byte_length);
        Self::new(if is_write { WRITE } else { READ }, namespace)
            .with_address(FIRST_POINTER, first)
            .with_address(SECOND_POINTER, second)
            .with_address(10, first_sector)
            .with(12, sector_count - 1)
    }

    pub fn dwords(&self, identifier: u16) -> [u32; DWORD_COUNT] {
        let mut dwords = self.0;
        dwords[0] |= u32::from(identifier) << IDENTIFIER_SHIFT;
        dwords
    }
}

/// Returns the two page pointers for the data of `slot`. If it has more than two pages, the second
/// one leads to a list of all but the first, which lies in the first page of the slot.
fn describe_pages(slot: &mut Slot, byte_length: usize) -> (u64, u64) {
    let data = slot.data_address();
    let page = |index: usize| data + (index * PAGE_SIZE) as u64;
    match byte_length.div_ceil(PAGE_SIZE) {
        0 | 1 => (data, 0),
        2 => (data, page(1)),
        page_count => {
            for index in 1..page_count {
                slot.buffer.write((index - 1) * size_of::<u64>(), page(index));
            }
            (data, slot.buffer.physical_address(0))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::disk::slot::{DATA_SIZE, allocate_slots};
    use crate::drivers::dma::AddressWidth;

    fn slot() -> Slot {
        allocate_slots(1, AddressWidth::Bits64).unwrap().pop().unwrap()
    }

    fn address(dwords: &[u32; DWORD_COUNT], index: usize) -> u64 {
        u64::from(dwords[index + 1]) << 32 | u64::from(dwords[index])
    }

    #[test]
    fn a_transfer_says_where_and_how_much() {
        let mut slot = slot();
        let dwords = Command::transfer(&mut slot, true, 3, 0x1_2345_6789, 8, 4096).dwords(0xabcd);
        assert_eq!(dwords[..2], [0xabcd_0001, 3]);
        assert_eq!(address(&dwords, 6), slot.data_address());
        assert_eq!(address(&dwords, 8), 0);
        assert_eq!(dwords[10..13], [0x2345_6789, 1, 7]);
        let dwords = Command::transfer(&mut slot, false, 1, 0, 1, 512).dwords(0);
        assert_eq!((dwords[0], dwords[12]), (2, 0));
    }

    #[test]
    fn pages_are_described_directly_or_in_a_list() {
        let mut slot = slot();
        let data = slot.data_address();
        assert_eq!(describe_pages(&mut slot, PAGE_SIZE), (data, 0));
        assert_eq!(describe_pages(&mut slot, PAGE_SIZE + 512), (data, data + 4096));
        assert_eq!(describe_pages(&mut slot, 2 * PAGE_SIZE), (data, data + 4096));
        let list = slot.buffer.physical_address(0);
        assert_eq!(describe_pages(&mut slot, 2 * PAGE_SIZE + 512), (data, list));
        assert_eq!(slot.buffer.read::<u64>(8), data + 8192);
        assert_eq!(slot.buffer.read::<u64>(16), 0);
        describe_pages(&mut slot, DATA_SIZE);
        let page_count = DATA_SIZE / PAGE_SIZE;
        for index in 1..page_count {
            let entry: u64 = slot.buffer.read((index - 1) * 8);
            assert_eq!(entry, data + (index * PAGE_SIZE) as u64);
        }
    }

    #[test]
    fn admin_commands_have_their_fields() {
        let list = Command::identify(Identify::ActiveNamespaces, 0x5000).dwords(9);
        assert_eq!((list[0], list[1], list[10]), (0x0009_0006, 0, 2));
        assert_eq!(address(&list, 6), 0x5000);
        let namespace = Command::identify(Identify::Namespace(7), 0).dwords(0);
        assert_eq!((namespace[1], namespace[10]), (7, 0));
        let completion = Command::create_completion_queue(1, 64, 0x1_0000_2000).dwords(0);
        assert_eq!((completion[0], completion[10], completion[11]), (5, 63 << 16 | 1, 3));
        assert_eq!(address(&completion, 6), 0x1_0000_2000);
        let submission = Command::create_submission_queue(1, 2, 0).dwords(0);
        assert_eq!((submission[0], submission[10], submission[11]), (1, 1 << 16 | 1, 1 << 16 | 1));
    }
}
