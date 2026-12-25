//! The rings through which the kernel and the controller pass blocks to each other.

use super::trb::{CYCLE, TRB_SIZE, Trb};
use crate::drivers::dma::{
    AddressWidth, DmaBuffer, OutOfDmaMemory, PAGE_SIZE, after_taking_back, before_handing_over,
};

const BLOCK_COUNT: usize = PAGE_SIZE / TRB_SIZE;
/// The last block leads back to the first.
const LINK_INDEX: usize = BLOCK_COUNT - 1;
/// How many blocks can wait in a ring that the kernel fills.
pub const CAPACITY: usize = LINK_INDEX - 1;
const CONTROL_WORD: usize = 12;

fn write_block(buffer: &mut DmaBuffer, index: usize, trb: Trb, cycle: bool) {
    let offset = index * TRB_SIZE;
    buffer.write(offset, trb.parameter);
    buffer.write(offset + 8, trb.status);
    // The controller may take the block as soon as it sees the cycle bit.
    before_handing_over();
    buffer.write(offset + CONTROL_WORD, trb.control | if cycle { CYCLE } else { 0 });
}

/// A ring for commands or for the transfers of one endpoint. The user must not have more than
/// [`CAPACITY`] blocks waiting in it.
pub struct ProducerRing {
    buffer: DmaBuffer,
    next: usize,
    cycle: bool,
}

impl ProducerRing {
    pub fn allocate(width: AddressWidth) -> Result<Self, OutOfDmaMemory> {
        Ok(Self { buffer: DmaBuffer::allocate(PAGE_SIZE, width)?, next: 0, cycle: true })
    }

    /// Hands a block to the controller, which still has to be told. Returns the block's address.
    pub fn push(&mut self, trb: Trb) -> u64 {
        let address = self.buffer.physical_address(self.next * TRB_SIZE);
        write_block(&mut self.buffer, self.next, trb, self.cycle);
        self.next += 1;
        if self.next == LINK_INDEX {
            let link = Trb::link_to_start(self.buffer.physical_address(0));
            write_block(&mut self.buffer, LINK_INDEX, link, self.cycle);
            self.next = 0;
            self.cycle = !self.cycle;
        }
        address
    }

    /// Where the controller must go on to skip all blocks so far: an address with the cycle bit.
    pub fn position(&self) -> u64 {
        self.buffer.physical_address(self.next * TRB_SIZE) | u64::from(self.cycle)
    }

    /// # Safety
    /// As for [`DmaBuffer::release`].
    pub unsafe fn release(self) {
        // SAFETY: the caller vouches for the controller.
        unsafe { self.buffer.release() };
    }
}

/// The ring in which the controller reports, and the table that tells it where the ring is.
pub struct EventRing {
    buffer: DmaBuffer,
    table: DmaBuffer,
    next: usize,
    cycle: bool,
}

impl EventRing {
    pub const TABLE_ENTRIES: u32 = 1;

    pub fn allocate(width: AddressWidth) -> Result<Self, OutOfDmaMemory> {
        let buffer = DmaBuffer::allocate(PAGE_SIZE, width)?;
        let mut table = DmaBuffer::allocate(PAGE_SIZE, width)?;
        table.write(0, buffer.physical_address(0));
        table.write(8, BLOCK_COUNT as u32);
        Ok(Self { buffer, table, next: 0, cycle: true })
    }

    pub fn table_address(&self) -> u64 {
        self.table.physical_address(0)
    }

    /// The address of the next event that the kernel will read.
    pub fn position(&self) -> u64 {
        self.buffer.physical_address(self.next * TRB_SIZE)
    }

    pub fn has_event(&self) -> bool {
        self.read_control() & CYCLE == u32::from(self.cycle)
    }

    fn read_control(&self) -> u32 {
        self.buffer.read(self.next * TRB_SIZE + CONTROL_WORD)
    }

    pub fn pop(&mut self) -> Option<Trb> {
        let control = self.read_control();
        if control & CYCLE != u32::from(self.cycle) {
            return None;
        }
        after_taking_back();
        let offset = self.next * TRB_SIZE;
        let trb = Trb {
            parameter: self.buffer.read(offset),
            status: self.buffer.read(offset + 8),
            control: control & !CYCLE,
        };
        self.next += 1;
        if self.next == BLOCK_COUNT {
            self.next = 0;
            self.cycle = !self.cycle;
        }
        Some(trb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads a ring as the controller does.
    struct Reader {
        address: u64,
        cycle: u32,
    }

    impl Reader {
        fn take(&mut self, ring: &ProducerRing) -> Option<(u64, u64)> {
            loop {
                let offset = (self.address - ring.buffer.physical_address(0)) as usize;
                let control: u32 = ring.buffer.read(offset + CONTROL_WORD);
                if control & CYCLE != self.cycle {
                    return None;
                }
                let parameter = ring.buffer.read(offset);
                if control >> 10 == 6 {
                    assert_eq!(control & 0b10, 0b10);
                    self.address = parameter;
                    self.cycle ^= 1;
                    continue;
                }
                let address = self.address;
                self.address += TRB_SIZE as u64;
                return Some((address, parameter));
            }
        }
    }

    #[test]
    fn a_reader_gets_every_block_once_across_the_end_of_the_ring() {
        let mut ring = ProducerRing::allocate(AddressWidth::Bits64).unwrap();
        let mut reader = Reader { address: ring.position() & !1, cycle: 1 };
        let mut expected = Vec::new();
        for number in 0..3 * BLOCK_COUNT as u64 {
            expected.push((ring.push(Trb::normal(number, 8)), number));
            if number % 100 == 99 {
                let taken: Vec<_> = core::iter::from_fn(|| reader.take(&ring)).collect();
                assert_eq!(taken, expected);
                expected.clear();
            }
        }
        while reader.take(&ring).is_some() {}
        assert_eq!(ring.position() & 1, u64::from(reader.cycle));
        ring.push(Trb::normal(1, 8));
        assert!(reader.take(&ring).is_some());
    }

    #[test]
    fn events_are_read_once_and_only_when_they_are_there() {
        let mut ring = EventRing::allocate(AddressWidth::Bits64).unwrap();
        assert_eq!(ring.table.read::<u64>(0), ring.position());
        let mut cycle = true;
        for number in 0..3 * BLOCK_COUNT {
            assert!(!ring.has_event());
            assert_eq!(ring.pop(), None);
            let trb = Trb { parameter: number as u64, status: 5, control: 33 << 10 };
            let index = number % BLOCK_COUNT;
            write_block(&mut ring.buffer, index, trb, cycle);
            cycle ^= index + 1 == BLOCK_COUNT;
            assert!(ring.has_event());
            assert_eq!(ring.pop(), Some(trb));
        }
    }
}
