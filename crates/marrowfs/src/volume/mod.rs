mod check;
mod commit;
mod directories;
mod files;
mod inodes;
mod mount;
mod reading;
mod trees;
mod walk;

use alloc::vec::Vec;

use crate::cache::Cache;
use crate::error::{Damage, Error};
use crate::layout::{MAXIMUM_HEIGHT, ROOT_INODE, Superblock};
use crate::space::Space;
use crate::{Attributes, BLOCK_SIZE, BlockDevice, Kind, NodeId, VolumeId, WRITE_BYTES};

pub use check::Summary;

/// The least cache with which every operation fits between two commits.
const MINIMUM_CACHE_BLOCKS: usize = 128;
/// 128 KiB, the most that the drivers move with one command.
const TRANSFER_BLOCKS: usize = 32;

/// Blocks on the way from the superblock to an inode, or from an inode to a data block.
const PATH_BLOCKS: u64 = MAXIMUM_HEIGHT as u64 + 1;
/// The most blocks a write changes besides those with data: three levels of its tree with two
/// blocks each if it crosses a border, the topmost block, one more on each level if the tree grows
/// that much, and the way to the inode.
const WRITE_OVERHEAD_BLOCKS: u64 = 3 * 2 + 1 + MAXIMUM_HEIGHT as u64 + PATH_BLOCKS;
/// An entry and its directory, and the new inode. One of the two trees can grow by a level, and so
/// can the other.
const CREATE_BLOCKS: u64 = 3 * (PATH_BLOCKS + 1);
/// Two entries and their directories, and the inodes of what moves and what it replaces.
const RENAME_BLOCKS: u64 = 6 * PATH_BLOCKS + 1;
/// The entry, its directory, the inode, and the first inodes if only those are left.
const REMOVE_BLOCKS: u64 = 4 * PATH_BLOCKS;
/// These blocks can be used only by operations that free others, which need new blocks first.
const KEPT_BLOCKS: u64 = 64;

const _: () = assert!(REMOVE_BLOCKS <= KEPT_BLOCKS);
const _: () = {
    let most_blocks = (WRITE_BYTES / BLOCK_SIZE) as u64 + 1 + WRITE_OVERHEAD_BLOCKS;
    let limit = changed_limit(MINIMUM_CACHE_BLOCKS) as u64;
    assert!(most_blocks <= limit && RENAME_BLOCKS <= limit && CREATE_BLOCKS <= limit);
    assert!(MINIMUM_CACHE_BLOCKS - changed_limit(MINIMUM_CACHE_BLOCKS) >= TRANSFER_BLOCKS);
};

/// Changed blocks that a cache may hold. The rest is for reading.
const fn changed_limit(cache_blocks: usize) -> usize {
    cache_blocks - cache_blocks.div_ceil(4)
}

/// An operation prepares everything that can fail before it changes anything, so what follows can
/// only fail if the volume in memory is wrong.
const LOST_BLOCK: Damage = Damage("a prepared block is missing");

type Result<T, D> = core::result::Result<T, Error<<D as BlockDevice>::Error>>;

#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// At least 128 are used.
    pub cache_blocks: usize,
    pub is_read_only: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { cache_blocks: 1024, is_read_only: false }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub node: NodeId,
    pub kind: Kind,
    /// For a directory, the bytes that its entries take up.
    pub size: u64,
    pub attributes: Attributes,
}

/// A mounted volume. Changes collect in memory until `sync`, or until there is no room for more.
///
/// An operation that fails has changed nothing that can be seen. Any operation that changes
/// something can return the error of a commit that had to come first.
pub struct Volume<D: BlockDevice> {
    device: D,
    /// As it was committed last, except for the inode table, which is that of now.
    superblock: Superblock,
    space: Space,
    cache: Cache,
    /// Room for `TRANSFER_BLOCKS`.
    transfer: Vec<u8>,
    /// Room for all slots of the cache, for sorting them.
    commit_order: Vec<u32>,
    /// All inodes before this one are in use.
    first_free_inode: u64,
    used_inodes: u64,
    /// New blocks that the operation at hand may still take.
    budget: u64,
    /// Nobody knows whether the disk has the superblock that was written last.
    is_in_doubt: bool,
    is_read_only: bool,
    damage: Option<Error<D::Error>>,
}

impl<D: BlockDevice> Volume<D> {
    pub const ROOT: NodeId = NodeId(ROOT_INODE);

    /// Why the volume can't be changed, if that is because of damage.
    pub fn damage(&self) -> Option<Error<D::Error>> {
        self.damage
    }

    pub fn is_read_only(&self) -> bool {
        self.is_read_only
    }

    pub fn id(&self) -> VolumeId {
        self.superblock.id
    }

    /// The number of the last commit.
    pub fn generation(&self) -> u64 {
        self.superblock.generation
    }

    pub fn block_count(&self) -> u64 {
        self.superblock.block_count
    }

    /// Blocks that would be free after a commit. The last 64 are kept for removing files. Without
    /// a meaning if the volume is damaged.
    pub fn free_blocks(&self) -> u64 {
        self.space.free()
    }

    /// Whether something isn't committed, or a commit is in doubt.
    pub fn has_changes(&self) -> bool {
        self.is_in_doubt || self.cache.changed_count() > 0
    }

    pub fn device_mut(&mut self) -> &mut D {
        &mut self.device
    }

    /// Gives back the device without a commit.
    pub fn into_device(self) -> D {
        self.device
    }

    /// Makes sure that the volume can be changed. If the last commit is in doubt, it has to succeed
    /// first.
    fn prepare_change(&mut self) -> Result<(), D> {
        if self.is_read_only {
            return Err(Error::ReadOnly);
        }
        if self.is_in_doubt {
            self.commit()?;
        }
        Ok(())
    }

    /// Makes sure that there is room for `blocks` new blocks in the cache and on the disk, and
    /// that `kept` more stay free on the disk.
    fn reserve(&mut self, blocks: u64, kept: u64) -> Result<(), D> {
        if self.space.free() < blocks + kept {
            return Err(Error::NoSpace);
        }
        let changed_after = self.cache.changed_count() as u64 + blocks;
        if self.space.available() < blocks + kept
            || changed_after > changed_limit(self.cache.len()) as u64
        {
            self.commit()?;
        }
        self.budget = blocks;
        Ok(())
    }

    fn allocate(&mut self) -> core::result::Result<u64, Damage> {
        const TOO_FEW: Damage = Damage("an operation needs more blocks than expected");
        self.budget = self.budget.checked_sub(1).ok_or(TOO_FEW)?;
        self.space.allocate().ok_or(TOO_FEW)
    }

    /// Gives back a block and forgets its contents.
    fn release(&mut self, block: u64) -> core::result::Result<(), Damage> {
        self.space.release(block)?;
        self.cache.remove(block);
        Ok(())
    }

    /// Takes the result of the part of an operation that changes what can be seen. If it failed,
    /// the state in memory is wrong and must never reach the disk.
    fn finish<T>(&mut self, result: core::result::Result<T, Damage>) -> Result<T, D> {
        result.map_err(|damage| {
            self.is_read_only = true;
            let error = Error::from(damage);
            self.damage = Some(error);
            error
        })
    }
}
