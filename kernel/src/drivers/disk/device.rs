//! A disk on a [`RequestQueue`].

use super::queue::{DiskHardware, FLUSH_TIME_LIMIT, RequestQueue, TRANSFER_TIME_LIMIT};
use super::requests::RequestTarget;
use super::slot::{DATA_SIZE, Slot};
use super::write_cache::{WriteCache, WritesLost};
use crate::drivers::block::{BlockDevice, BlockDeviceInfo, BlockError};
use crate::drivers::registry::register_block_device;
use crate::info;
use crate::sync::SpinLock;
use alloc::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Read,
    Write,
}

/// How to say it to this kind of disk.
pub trait CommandSet<Target: RequestTarget>: Send + Sync {
    /// Moves `byte_length` bytes between the disk and the data of `slot`.
    fn transfer(
        &self,
        slot: &mut Slot,
        direction: Direction,
        first_sector: u64,
        byte_length: usize,
    ) -> Target::Command;

    /// Returns `None` if the disk has no cache that could lose data.
    fn flush(&self, slot: &mut Slot) -> Option<Target::Command>;
}

pub struct Disk<Hardware: DiskHardware, Commands> {
    info: BlockDeviceInfo,
    queue: Arc<RequestQueue<Hardware>>,
    commands: Commands,
    cache: SpinLock<WriteCache>,
    /// In bytes, whole sectors.
    largest_transfer: usize,
}

impl<Hardware, Commands> Disk<Hardware, Commands>
where
    Hardware: DiskHardware + 'static,
    Commands: CommandSet<Hardware> + 'static,
{
    pub fn register(
        info: BlockDeviceInfo,
        queue: Arc<RequestQueue<Hardware>>,
        commands: Commands,
        most_bytes: usize,
    ) {
        let sector_size = info.sector_size.bytes();
        let largest_transfer = most_bytes.min(DATA_SIZE) / sector_size * sector_size;
        assert!(largest_transfer != 0, "a device can move at least a page");
        info!(
            "{}: {}, {} MiB",
            info.name,
            info.model,
            (u128::from(info.sector_count) * sector_size as u128) >> 20
        );
        let cache = SpinLock::new(WriteCache::default());
        register_block_device(Arc::new(Self { info, queue, commands, cache, largest_transfer }));
    }

    /// The sectors at which the pieces of a request start.
    fn piece_starts(
        &self,
        first_sector: u64,
    ) -> impl Iterator<Item = u64> + use<Hardware, Commands> {
        let step = self.largest_transfer / self.info.sector_size.bytes();
        (0..).map(move |piece| first_sector + piece * step as u64)
    }
}

impl<Hardware, Commands> BlockDevice for Disk<Hardware, Commands>
where
    Hardware: DiskHardware + 'static,
    Commands: CommandSet<Hardware> + 'static,
{
    fn info(&self) -> &BlockDeviceInfo {
        &self.info
    }

    fn read_sectors(&self, first_sector: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        self.queue.with_slot(|slot| {
            let pieces = buffer.chunks_mut(self.largest_transfer);
            for (piece, start) in pieces.zip(self.piece_starts(first_sector)) {
                let command = self.commands.transfer(slot, Direction::Read, start, piece.len());
                self.queue.run(slot, command, TRANSFER_TIME_LIMIT)?;
                slot.copy_data_to(piece);
            }
            Ok(())
        })
    }

    fn write_sectors(&self, first_sector: u64, data: &[u8]) -> Result<(), BlockError> {
        self.queue.with_slot(|slot| {
            let pieces = data.chunks(self.largest_transfer);
            for (piece, start) in pieces.zip(self.piece_starts(first_sector)) {
                slot.fill(piece);
                let resets = self.queue.resets();
                self.cache.lock().note_write(resets);
                let command = self.commands.transfer(slot, Direction::Write, start, piece.len());
                self.queue.run(slot, command, TRANSFER_TIME_LIMIT)?;
            }
            Ok(())
        })
    }

    fn flush(&self) -> Result<(), BlockError> {
        self.queue.with_slot(|slot| {
            let Some(command) = self.commands.flush(slot) else { return Ok(()) };
            let resets = self.queue.resets();
            let start = self.cache.lock().start_flush(resets);
            if let Err(error) = self.queue.run(slot, command, FLUSH_TIME_LIMIT) {
                self.cache.lock().fail_flush(start);
                return Err(error);
            }
            let resets = self.queue.resets();
            let result = self.cache.lock().end_flush(start, resets);
            result.map_err(|WritesLost| BlockError::WritesLost)
        })
    }
}
