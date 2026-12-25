//! ATA commands, and how they lie in memory for the adapter.

use crate::drivers::dma::DmaBuffer;

const IDENTIFY_DEVICE: u8 = 0xec;
const READ_DMA_EXT: u8 = 0x25;
const WRITE_DMA_EXT: u8 = 0x35;
const FLUSH_CACHE_EXT: u8 = 0xea;
/// The sector number counts sectors, not heads and cylinders.
const DEVICE_LBA: u8 = 1 << 6;

const REGISTER_FIS: u8 = 0x27;
const FIS_IS_COMMAND: u8 = 1 << 7;
const FIS_SIZE: usize = 20;

/// A command table is the command and, from here on, the list of memory for its data.
const MEMORY_LIST: usize = 0x80;
const MEMORY_ENTRY_SIZE: usize = 16;
pub const TABLE_SIZE: usize = MEMORY_LIST + MEMORY_ENTRY_SIZE;
/// One entry of the list describes at most this much.
const MOST_BYTES_PER_ENTRY: usize = 4 << 20;

const HEADER_WRITE: u32 = 1 << 6;
const HEADER_ENTRY_COUNT_SHIFT: u32 = 16;
/// Offset in a header of the number of bytes that the adapter has moved.
const HEADER_MOVED_BYTES: usize = 4;

/// The part of an ATA command that differs between commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtaCommand {
    opcode: u8,
    device: u8,
    first_sector: u64,
    sector_count: u16,
    is_write: bool,
}

impl AtaCommand {
    const WITHOUT_DATA: Self =
        Self { opcode: 0, device: 0, first_sector: 0, sector_count: 0, is_write: false };

    /// The answer has 512 bytes, whatever the size of the drive's sectors.
    pub const IDENTIFY: Self = Self { opcode: IDENTIFY_DEVICE, ..Self::WITHOUT_DATA };
    pub const FLUSH: Self =
        Self { opcode: FLUSH_CACHE_EXT, device: DEVICE_LBA, ..Self::WITHOUT_DATA };

    pub fn transfer(is_write: bool, first_sector: u64, sector_count: u16) -> Self {
        let opcode = if is_write { WRITE_DMA_EXT } else { READ_DMA_EXT };
        Self { opcode, device: DEVICE_LBA, first_sector, sector_count, is_write }
    }

    /// The command as it goes to the drive.
    fn fis(&self) -> [u8; FIS_SIZE] {
        let [low, middle, high, next_low, next_middle, next_high, ..] =
            self.first_sector.to_le_bytes();
        let [count_low, count_high] = self.sector_count.to_le_bytes();
        let mut fis = [0; FIS_SIZE];
        fis[..4].copy_from_slice(&[REGISTER_FIS, FIS_IS_COMMAND, self.opcode, 0]);
        fis[4..8].copy_from_slice(&[low, middle, high, self.device]);
        fis[8..11].copy_from_slice(&[next_low, next_middle, next_high]);
        fis[12..14].copy_from_slice(&[count_low, count_high]);
        fis
    }
}

/// A command whose table is in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Command {
    table: u64,
    is_write: bool,
    byte_length: u32,
}

impl Command {
    /// Writes the table to `offset`, which must be a multiple of 128. The data is `byte_length`
    /// contiguous bytes at the address `data`, an even number.
    pub fn build(
        memory: &mut DmaBuffer,
        offset: usize,
        command: &AtaCommand,
        data: u64,
        byte_length: usize,
    ) -> Self {
        assert!(byte_length.is_multiple_of(2) && byte_length <= MOST_BYTES_PER_ENTRY);
        memory.clear(offset, TABLE_SIZE);
        memory.copy_from(offset, &command.fis());
        if byte_length != 0 {
            let entry = offset + MEMORY_LIST;
            memory.write(entry, data as u32);
            memory.write(entry + 4, (data >> u32::BITS) as u32);
            memory.write(entry + 12, byte_length as u32 - 1);
        }
        let table = memory.physical_address(offset);
        Self { table, is_write: command.is_write, byte_length: byte_length as u32 }
    }

    /// Writes the header that leads to the table.
    pub fn write_header(&self, memory: &mut DmaBuffer, offset: usize) {
        let entry_count = u32::from(self.byte_length != 0);
        let write = if self.is_write { HEADER_WRITE } else { 0 };
        let fis_dwords = (FIS_SIZE / size_of::<u32>()) as u32;
        memory.write(offset, entry_count << HEADER_ENTRY_COUNT_SHIFT | write | fis_dwords);
        memory.write(offset + HEADER_MOVED_BYTES, 0_u32);
        memory.write(offset + 8, self.table as u32);
        memory.write(offset + 12, (self.table >> u32::BITS) as u32);
    }

    /// True if the adapter says in the header that it has moved all data.
    pub fn is_complete(&self, memory: &DmaBuffer, header: usize) -> bool {
        memory.read::<u32>(header + HEADER_MOVED_BYTES) == self.byte_length
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::dma::AddressWidth;

    fn bytes(memory: &DmaBuffer, offset: usize) -> [u8; FIS_SIZE] {
        let mut bytes = [0; FIS_SIZE];
        memory.copy_to(offset, &mut bytes);
        bytes
    }

    #[test]
    fn a_transfer_is_built() {
        let mut memory = DmaBuffer::allocate(4096, AddressWidth::Bits64).unwrap();
        memory.write(0x180 + 14, 0xff_u8);
        let ata = AtaCommand::transfer(true, 0x0605_0403_0201, 0x0807);
        let command = Command::build(&mut memory, 0x180, &ata, 0x9_8765_4000, 0x2_0000);
        let expected = [0x27, 0x80, 0x35, 0, 1, 2, 3, 0x40, 4, 5, 6, 0, 7, 8, 0, 0, 0, 0, 0, 0];
        assert_eq!(bytes(&memory, 0x180), expected);
        assert_eq!(memory.read::<u64>(0x200), 0x9_8765_4000);
        assert_eq!(memory.read::<u32>(0x208), 0);
        assert_eq!(memory.read::<u32>(0x20c), 0x1_ffff);
        command.write_header(&mut memory, 0);
        assert_eq!(memory.read::<u32>(0), 1 << 16 | 1 << 6 | 5);
        assert_eq!(memory.read::<u64>(8), memory.physical_address(0x180));
        assert!(!command.is_complete(&memory, 0));
        memory.write(4, 0x2_0000_u32);
        assert!(command.is_complete(&memory, 0));
    }

    #[test]
    fn commands_without_data_have_no_memory() {
        let mut memory = DmaBuffer::allocate(4096, AddressWidth::Bits64).unwrap();
        let command = Command::build(&mut memory, 0x100, &AtaCommand::FLUSH, 0, 0);
        command.write_header(&mut memory, 0);
        assert_eq!(memory.read::<u32>(0), 5);
        assert_eq!(memory.read::<u8>(0x102), 0xea);
        assert_eq!(memory.read::<u64>(0x180), 0);
        assert!(command.is_complete(&memory, 0));
    }

    #[test]
    fn reading_and_identifying_have_their_opcodes() {
        assert_eq!(AtaCommand::transfer(false, 0, 1).fis()[2], 0x25);
        assert_eq!(AtaCommand::IDENTIFY.fis()[2], 0xec);
    }
}
