use crate::error::Error;
use crate::layout::{
    INODE_SIZE, INODES_PER_BLOCK, Inode, MAXIMUM_BLOCKS, MINIMUM_BLOCKS, Pointer, ROOT_INODE,
    SUPERBLOCKS, Superblock, Tree,
};
use crate::{Attributes, BLOCK_SIZE, BlockDevice, Kind, VolumeId, memory};

const FIRST_GENERATION: u64 = 0;
const TABLE_BLOCK: u64 = 1;

/// Makes an empty volume that covers the device.
pub fn format<D: BlockDevice>(device: &mut D, id: VolumeId) -> Result<(), Error<D::Error>> {
    let block_count = device.block_count();
    if !(MINIMUM_BLOCKS..=MAXIMUM_BLOCKS).contains(&block_count) {
        return Err(Error::VolumeSize);
    }
    let mut block = memory::filled(BLOCK_SIZE, 0)?;
    // The old volume must be gone before anything of the new one overwrites its blocks.
    for place in SUPERBLOCKS {
        device.write(place, &block).map_err(Error::Device)?;
    }
    device.flush().map_err(Error::Device)?;

    let root = Inode::empty(Kind::Directory, ROOT_INODE, Attributes::DEFAULT);
    root.encode(&mut block[ROOT_INODE as usize * INODE_SIZE..][..INODE_SIZE]);
    let table = Pointer { block: TABLE_BLOCK, checksum: crc32::checksum(&block) };
    device.write(TABLE_BLOCK, &block).map_err(Error::Device)?;
    device.flush().map_err(Error::Device)?;

    let superblock = Superblock {
        block_count,
        generation: FIRST_GENERATION,
        id,
        table: Tree { root: table, height: 0 },
        inode_count: INODES_PER_BLOCK,
    };
    superblock.encode(&mut block);
    device.write(Superblock::place(FIRST_GENERATION), &block).map_err(Error::Device)?;
    device.flush().map_err(Error::Device)
}
