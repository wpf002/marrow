//! The part of a disk that holds a volume.

use crate::drivers::block::{BlockDevice, BlockError};
use alloc::sync::Arc;
use alloc::vec;
use diskimage::gpt::{self, FoundPartition, Guid, ReadError, ReadSectors};
use marrowfs::BLOCK_SIZE;

/// Blocks count from the start of the partition, so that may be any sector.
pub struct Partition {
    disk: Arc<dyn BlockDevice>,
    first_sector: u64,
    block_count: u64,
}

impl Partition {
    /// The first partition of a disk with this type, and its number.
    pub fn find(
        disk: &Arc<dyn BlockDevice>,
        type_guid: Guid,
    ) -> Result<Option<(u32, Self)>, ReadError<BlockError>> {
        let mut buffer = vec![0; disk.info().sector_size.bytes()];
        let found = gpt::find_partition(&mut Sectors(&**disk), type_guid, &mut buffer)?;
        Ok(found.map(|FoundPartition { number, first_sector, sector_count, .. }| {
            (number, Self::new(disk.clone(), first_sector, sector_count))
        }))
    }

    /// A last block that isn't whole is left out.
    pub fn new(disk: Arc<dyn BlockDevice>, first_sector: u64, sector_count: u64) -> Self {
        let block_count = sector_count / sectors_per_block(&*disk);
        Self { disk, first_sector, block_count }
    }

    /// Where a request starts on the disk. The disk itself would accept what lies outside of the
    /// partition.
    fn first_sector_of(&self, first_block: u64, byte_length: usize) -> Result<u64, BlockError> {
        first_block
            .checked_add(byte_length.div_ceil(BLOCK_SIZE) as u64)
            .filter(|end| *end <= self.block_count)
            .and_then(|_| first_block.checked_mul(sectors_per_block(&*self.disk)))
            .and_then(|sector| sector.checked_add(self.first_sector))
            .ok_or(BlockError::OutOfRange)
    }
}

fn sectors_per_block(disk: &dyn BlockDevice) -> u64 {
    (BLOCK_SIZE / disk.info().sector_size.bytes()) as u64
}

impl marrowfs::BlockDevice for Partition {
    type Error = BlockError;

    fn block_count(&self) -> u64 {
        self.block_count
    }

    fn read(&mut self, first_block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        self.disk.read(self.first_sector_of(first_block, buffer.len())?, buffer)
    }

    fn write(&mut self, first_block: u64, data: &[u8]) -> Result<(), BlockError> {
        self.disk.write(self.first_sector_of(first_block, data.len())?, data)
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        self.disk.flush()
    }
}

struct Sectors<'a>(&'a dyn BlockDevice);

impl ReadSectors for Sectors<'_> {
    type Error = BlockError;

    fn sector_size(&self) -> usize {
        self.0.info().sector_size.bytes()
    }

    fn sector_count(&self) -> u64 {
        self.0.info().sector_count
    }

    fn read_sector(&mut self, sector: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        self.0.read(sector, buffer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::block::SectorSize;
    use crate::fs::test_disk::TestDisk;
    use marrowfs::BlockDevice as _;

    #[test]
    fn blocks_count_from_any_first_sector() {
        const FIRST: u64 = 3;
        // Two whole blocks and a part of one.
        const SECTORS: u64 = 23;
        let disk = TestDisk::new(SectorSize::Bytes512, 100);
        let mut partition = Partition::new(disk.clone(), FIRST, SECTORS);
        assert_eq!(partition.block_count(), 2);
        let start = FIRST as usize * 512;
        assert_eq!(partition.write(1, &[5; BLOCK_SIZE]), Ok(()));
        let contents = disk.contents.lock().unwrap().clone();
        assert!(contents[..start + BLOCK_SIZE].iter().all(|&byte| byte == 0));
        assert!(contents[start + BLOCK_SIZE..][..BLOCK_SIZE].iter().all(|&byte| byte == 5));
        assert!(contents[start + 2 * BLOCK_SIZE..].iter().all(|&byte| byte == 0));
        let mut both = [1; 2 * BLOCK_SIZE];
        assert_eq!(partition.read(0, &mut both), Ok(()));
        assert_eq!((both[0], both[BLOCK_SIZE]), (0, 5));
    }

    #[test]
    fn nothing_outside_of_the_partition_is_touched() {
        let disk = TestDisk::new(SectorSize::Bytes512, 100);
        let mut partition = Partition::new(disk.clone(), 8, 16);
        for first in [1, 2, 1 << 61, u64::MAX] {
            assert_eq!(partition.write(first, &[5; 2 * BLOCK_SIZE]), Err(BlockError::OutOfRange));
            let mut buffer = [0; 2 * BLOCK_SIZE];
            assert_eq!(partition.read(first, &mut buffer), Err(BlockError::OutOfRange));
        }
        assert!(disk.contents.lock().unwrap().iter().all(|&byte| byte == 0));
    }
}
