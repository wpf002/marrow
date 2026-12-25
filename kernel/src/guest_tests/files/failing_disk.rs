//! Stands between a filesystem and its disk, and fails when a test wants it to.

use crate::drivers::block::{BlockDevice, BlockDeviceInfo, BlockError};
use crate::sync::SpinLock;
use alloc::sync::Arc;

/// What a disk could give for a sector that has gone bad.
const FAILURE: BlockError = BlockError::Device(0x281);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Behaviour {
    Works,
    ReadsFail,
    WritesFail,
    FlushesFail,
    /// Nothing that is written reaches the disk, and every flush says so.
    LosesWrites,
}

pub struct FailingDisk {
    disk: Arc<dyn BlockDevice>,
    behaviour: SpinLock<Behaviour>,
}

impl FailingDisk {
    pub fn new(disk: Arc<dyn BlockDevice>, behaviour: Behaviour) -> Arc<Self> {
        Arc::new(Self { disk, behaviour: SpinLock::new(behaviour) })
    }

    pub fn set(&self, behaviour: Behaviour) {
        *self.behaviour.lock() = behaviour;
    }

    fn behaviour(&self) -> Behaviour {
        *self.behaviour.lock()
    }
}

impl BlockDevice for FailingDisk {
    fn info(&self) -> &BlockDeviceInfo {
        self.disk.info()
    }

    fn read_sectors(&self, first_sector: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        match self.behaviour() {
            Behaviour::ReadsFail => Err(FAILURE),
            _ => self.disk.read_sectors(first_sector, buffer),
        }
    }

    fn write_sectors(&self, first_sector: u64, data: &[u8]) -> Result<(), BlockError> {
        match self.behaviour() {
            Behaviour::WritesFail => Err(FAILURE),
            Behaviour::LosesWrites => Ok(()),
            _ => self.disk.write_sectors(first_sector, data),
        }
    }

    fn flush(&self) -> Result<(), BlockError> {
        match self.behaviour() {
            Behaviour::FlushesFail => Err(FAILURE),
            Behaviour::LosesWrites => Err(BlockError::WritesLost),
            _ => self.disk.flush(),
        }
    }
}
