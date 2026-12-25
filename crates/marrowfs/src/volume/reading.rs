//! Reading blocks through the cache.

use super::{Result, TRANSFER_BLOCKS, Volume};
use crate::error::{Damage, Error};
use crate::layout::{POINTER_SIZE, POINTERS_PER_BLOCK, Pointer, Tree, capacity};
use crate::{BLOCK_SIZE, BlockDevice};

const WRONG_CHECKSUM: Damage = Damage("a block doesn't match its checksum");

/// Where the pointer to the part of a tree with data block `index` lies in a block of `level`.
pub(super) fn pointer_offset(index: u64, level: u8) -> usize {
    let position = index / capacity(level - 1) % POINTERS_PER_BLOCK;
    position as usize * POINTER_SIZE
}

impl<D: BlockDevice> Volume<D> {
    /// Finds a block in the cache.
    fn cached(&mut self, pointer: Pointer) -> core::result::Result<Option<usize>, Damage> {
        let Some(slot) = self.cache.find(pointer.block) else {
            return Ok(None);
        };
        // A damaged volume can have two pointers to a block, one with a wrong checksum.
        if !self.cache.is_changed(slot) && self.cache.checksum(slot) != pointer.checksum {
            return Err(WRONG_CHECKSUM);
        }
        Ok(Some(slot))
    }

    pub(super) fn check_range(&self, pointer: Pointer) -> core::result::Result<(), Damage> {
        if self.superblock.has_block(pointer.block) {
            Ok(())
        } else {
            Err(Damage("a pointer leads outside the volume"))
        }
    }

    /// Brings a block into the cache, unless it is there. The slot is right until the next call
    /// that reads or adds a block, or longer if the block is changed.
    pub(super) fn load(&mut self, pointer: Pointer) -> Result<usize, D> {
        self.check_range(pointer)?;
        match self.cached(pointer)? {
            Some(slot) => Ok(slot),
            None => self.read_run(&[pointer]),
        }
    }

    /// Reads blocks that lie side by side and aren't in the cache. Returns the slot of the first.
    /// What is wrong with the others is found when they are needed.
    fn read_run(&mut self, run: &[Pointer]) -> Result<usize, D> {
        let buffer = &mut self.transfer[..run.len() * BLOCK_SIZE];
        self.device.read(run[0].block, buffer).map_err(Error::Device)?;
        let blocks = run.iter().zip(self.transfer.chunks_exact(BLOCK_SIZE));
        let mut first = Err(WRONG_CHECKSUM.into());
        // The first block comes last, so none of the others can push it out again.
        for (pointer, bytes) in blocks.rev() {
            first = Err(WRONG_CHECKSUM.into());
            if crc32::checksum(bytes) == pointer.checksum {
                let slot = self.cache.insert(pointer.block, pointer.checksum, bytes);
                first = slot.ok_or(Error::Corrupted("the cache has only changed blocks"));
            }
        }
        first
    }

    pub(super) fn pointer(
        &self,
        slot: usize,
        offset: usize,
    ) -> core::result::Result<Pointer, Damage> {
        Pointer::decode(&self.cache.bytes(slot)[offset..offset + POINTER_SIZE])
    }

    /// Finds the pointer to a data block, which can be a hole. `index` is within the capacity.
    fn find_leaf(&mut self, tree: Tree, index: u64) -> Result<Pointer, D> {
        let mut pointer = tree.root;
        for level in (1..=tree.height).rev() {
            if pointer.is_hole() {
                break;
            }
            let slot = self.load(pointer)?;
            pointer = self.pointer(slot, pointer_offset(index, level))?;
        }
        Ok(pointer)
    }

    /// Brings a data block of a tree into the cache, and with it those up to `end` that lie behind
    /// it on the disk. `None` stands for a hole.
    pub(super) fn load_leaf(
        &mut self,
        tree: Tree,
        index: u64,
        end: u64,
    ) -> Result<Option<usize>, D> {
        let first = self.find_leaf(tree, index)?;
        if first.is_hole() {
            return Ok(None);
        }
        self.check_range(first)?;
        if let Some(slot) = self.cached(first)? {
            return Ok(Some(slot));
        }
        let mut run = [first; TRANSFER_BLOCKS];
        let mut length = 1;
        while length < TRANSFER_BLOCKS && index + (length as u64) < end {
            // An error here comes back when the block itself is needed.
            let Ok(next) = self.find_leaf(tree, index + length as u64) else { break };
            if next.block != first.block + length as u64
                || self.check_range(next).is_err()
                || self.cache.find(next.block).is_some()
            {
                break;
            }
            run[length] = next;
            length += 1;
        }
        match self.read_run(&run[..length]) {
            // The reason can be one of the other blocks.
            Err(Error::Device(_)) if length > 1 => self.read_run(&run[..1]).map(Some),
            result => result.map(Some),
        }
    }
}
