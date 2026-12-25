//! A disk in memory that fails when a test wants it to.

use super::filesystem::FileSystem;
use super::partition::Partition;
use crate::drivers::block::{BlockDevice, BlockDeviceInfo, BlockError, SectorSize};
use alloc::sync::Arc;
use marrowfs::VolumeId;
use std::sync::Mutex;

pub struct TestDisk {
    info: BlockDeviceInfo,
    pub contents: Mutex<Vec<u8>>,
    pub write_error: Mutex<Option<BlockError>>,
    pub flush_error: Mutex<Option<BlockError>>,
}

impl TestDisk {
    pub fn new(sector_size: SectorSize, sector_count: u64) -> Arc<Self> {
        let info = BlockDeviceInfo {
            name: "test0".to_owned(),
            model: String::new(),
            serial_number: String::new(),
            sector_size,
            sector_count,
        };
        let contents = Mutex::new(vec![0; sector_count as usize * sector_size.bytes()]);
        Arc::new(Self {
            info,
            contents,
            write_error: Mutex::new(None),
            flush_error: Mutex::new(None),
        })
    }

    /// An empty volume of 8 MiB on a disk of its own.
    pub fn with_filesystem() -> (Arc<Self>, FileSystem<Partition>) {
        const SECTORS: u64 = 2048;
        let disk = Self::new(SectorSize::Bytes4096, SECTORS);
        let mut partition = Partition::new(disk.clone(), 0, SECTORS);
        marrowfs::format(&mut partition, VolumeId([7; 16])).unwrap();
        (disk, FileSystem::mount(partition).unwrap())
    }

    fn byte_offset(&self, sector: u64) -> usize {
        sector as usize * self.info.sector_size.bytes()
    }
}

impl BlockDevice for TestDisk {
    fn info(&self) -> &BlockDeviceInfo {
        &self.info
    }

    fn read_sectors(&self, first_sector: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        let start = self.byte_offset(first_sector);
        buffer.copy_from_slice(&self.contents.lock().unwrap()[start..start + buffer.len()]);
        Ok(())
    }

    fn write_sectors(&self, first_sector: u64, data: &[u8]) -> Result<(), BlockError> {
        if let Some(error) = *self.write_error.lock().unwrap() {
            return Err(error);
        }
        let start = self.byte_offset(first_sector);
        self.contents.lock().unwrap()[start..start + data.len()].copy_from_slice(data);
        Ok(())
    }

    fn flush(&self) -> Result<(), BlockError> {
        self.flush_error.lock().unwrap().map_or(Ok(()), Err)
    }
}
