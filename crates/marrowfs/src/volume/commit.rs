use super::{Result, TRANSFER_BLOCKS, Volume};
use crate::cache::Place;
use crate::error::Error;
use crate::layout::{MAXIMUM_HEIGHT, POINTER_SIZE, Pointer, Superblock};
use crate::{BLOCK_SIZE, BlockDevice};

/// Data blocks of files and directories. The pointer blocks above have the following ranks.
pub(super) const FILE_RANK: u8 = 0;
/// Blocks of the inode table, which hold the pointers to all files.
pub(super) const TABLE_RANK: u8 = FILE_RANK + MAXIMUM_HEIGHT + 1;
const HIGHEST_RANK: u8 = TABLE_RANK + MAXIMUM_HEIGHT;

impl<D: BlockDevice> Volume<D> {
    /// Returns once everything that was changed before would survive a loss of power.
    pub fn sync(&mut self) -> Result<(), D> {
        if !self.has_changes() {
            return Ok(());
        }
        if self.is_read_only {
            // Changes in a volume that can't be changed are left from the moment of the damage.
            return Err(self.damage.unwrap_or(Error::ReadOnly));
        }
        self.commit()
    }

    /// Makes all changes durable at once. After an error they are still in memory, and the next
    /// call writes all of them again.
    pub(super) fn commit(&mut self) -> Result<(), D> {
        let Some(generation) = self.superblock.generation.checked_add(1) else {
            return Err(Error::Corrupted("the last possible generation is reached"));
        };
        self.seal();
        self.write_changed_blocks()?;
        self.device.flush().map_err(Error::Device)?;

        let superblock = Superblock { generation, ..self.superblock };
        superblock.encode(&mut self.transfer[..BLOCK_SIZE]);
        self.is_in_doubt = true;
        self.device
            .write(Superblock::place(generation), &self.transfer[..BLOCK_SIZE])
            .map_err(Error::Device)?;
        self.device.flush().map_err(Error::Device)?;
        self.is_in_doubt = false;

        self.superblock = superblock;
        self.cache.commit();
        self.space.commit();
        Ok(())
    }

    /// Computes the checksums of all changed blocks, from the leaves up.
    fn seal(&mut self) {
        let table_root = &mut self.superblock.table.root;
        for rank in FILE_RANK..=HIGHEST_RANK {
            self.cache.seal(rank, |cache, block, place, checksum| match place {
                Place::Superblock => {
                    if table_root.block == block {
                        table_root.checksum = checksum;
                    }
                }
                Place::Block { slot, offset } => {
                    let pointer = &mut cache.bytes_mut(slot)[offset..offset + POINTER_SIZE];
                    // A block that couldn't be released is still there, but nothing leads to it.
                    if Pointer::decode(pointer).is_ok_and(|pointer| pointer.block == block) {
                        Pointer { block, checksum }.encode(pointer);
                    }
                }
            });
        }
    }

    /// Writes neighbouring blocks with one transfer.
    fn write_changed_blocks(&mut self) -> Result<(), D> {
        self.cache.list_changed(&mut self.commit_order);
        let mut start = 0;
        while let Some(&slot) = self.commit_order.get(start) {
            let first_block = self.cache.block(slot as usize);
            let mut length = 0;
            for (buffer, &slot) in
                self.transfer.chunks_exact_mut(BLOCK_SIZE).zip(&self.commit_order[start..])
            {
                if self.cache.block(slot as usize) != first_block + length as u64 {
                    break;
                }
                buffer.copy_from_slice(self.cache.bytes(slot as usize));
                length += 1;
            }
            debug_assert!((1..=TRANSFER_BLOCKS).contains(&length));
            self.device
                .write(first_block, &self.transfer[..length * BLOCK_SIZE])
                .map_err(Error::Device)?;
            start += length;
        }
        Ok(())
    }
}
