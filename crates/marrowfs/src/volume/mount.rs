use super::walk::Extent;
use super::{MINIMUM_CACHE_BLOCKS, Options, Result, TRANSFER_BLOCKS, Volume};
use crate::cache::Cache;
use crate::error::Error;
use crate::layout::{Candidate, MINIMUM_BLOCKS, ROOT_INODE, SUPERBLOCKS, Superblock};
use crate::space::{Bitmap, Space};
use crate::{BLOCK_SIZE, BlockDevice, memory};

/// The superblock to use, and why it may be one that is too old.
struct Chosen<E> {
    superblock: Superblock,
    unread: Option<Error<E>>,
}

impl<D: BlockDevice> Volume<D> {
    /// Finds the last commit and which blocks it uses. A volume with damage is mounted read-only,
    /// and `damage` says why.
    pub fn mount(mut device: D, options: Options) -> Result<Self, D> {
        let mut transfer = memory::filled(TRANSFER_BLOCKS * BLOCK_SIZE, 0)?;
        let chosen = choose_superblock(&mut device, &mut transfer[..BLOCK_SIZE])?;
        let superblock = chosen.superblock;
        let cache = Cache::new(options.cache_blocks.max(MINIMUM_CACHE_BLOCKS))?;
        let mut used = Bitmap::new(superblock.block_count)?;
        let mut volume = Self {
            device,
            superblock,
            space: Space::default(),
            transfer,
            commit_order: memory::filled(cache.len(), 0)?,
            cache,
            first_free_inode: ROOT_INODE,
            used_inodes: 0,
            budget: 0,
            is_in_doubt: false,
            is_read_only: options.is_read_only,
            damage: chosen.unread,
        };
        match volume.walk(&mut used, Extent::Pointers) {
            Ok(census) => {
                volume.used_inodes = census.used_inodes();
                volume.first_free_inode = census.first_free_inode(superblock.inode_count);
            }
            Err(error) => volume.damage = volume.damage.or(Some(error)),
        }
        volume.space = Space::new(used)?;
        // The superblock can still be in the cache of the disk only. Without it, a loss of power
        // brings back an older commit, whose blocks may be overwritten from now on.
        if volume.damage.is_none()
            && !volume.is_read_only
            && let Err(error) = volume.device.flush()
        {
            volume.damage = Some(Error::Device(error));
        }
        volume.is_read_only |= volume.damage.is_some();
        Ok(volume)
    }
}

fn choose_superblock<D: BlockDevice>(
    device: &mut D,
    buffer: &mut [u8],
) -> Result<Chosen<D::Error>, D> {
    if device.block_count() < MINIMUM_BLOCKS {
        return Err(Error::VolumeSize);
    }
    let mut newest: Option<Superblock> = None;
    let mut unread = None;
    let mut is_torn = false;
    for place in SUPERBLOCKS {
        if let Err(error) = device.read(place, buffer) {
            unread = Some(Error::Device(error));
            continue;
        }
        match Superblock::decode(buffer, place)? {
            Candidate::Nothing => {}
            Candidate::Torn => is_torn = true,
            Candidate::OtherVersion(version) => return Err(Error::UnsupportedVersion(version)),
            Candidate::Valid(superblock) => {
                if newest.is_none_or(|other| other.generation < superblock.generation) {
                    newest = Some(superblock);
                }
            }
        }
    }
    match newest {
        Some(superblock) if superblock.block_count > device.block_count() => {
            Err(Error::Corrupted("the volume is larger than its device"))
        }
        Some(superblock) => Ok(Chosen { superblock, unread }),
        None if is_torn => Err(unread.unwrap_or(Error::Corrupted("no superblock is intact"))),
        None => Err(unread.unwrap_or(Error::NotFormatted)),
    }
}
