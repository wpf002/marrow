//! The structures of the format and the rules for each of them alone.

use crate::error::Damage;
use crate::name::{Entry, Name};
use crate::volume::Status;
use crate::{Attributes, BLOCK_SIZE, Kind, NodeId, VolumeId};

const MAGIC: [u8; 8] = *b"MarrowFS";
const VERSION: u32 = 2;
/// Its inodes have zeros in place of the owner and mode. The first commit makes it the current one.
const VERSION_WITHOUT_OWNERS: u32 = 1;
/// One for even and one for odd generations.
pub(crate) const SUPERBLOCKS: [u64; 2] = [0, 256];
/// 4 MiB.
pub(crate) const MINIMUM_BLOCKS: u64 = 1024;
/// 1 TiB.
pub(crate) const MAXIMUM_BLOCKS: u64 = 1 << 28;

const VERSION_OFFSET: usize = 8;
const BLOCK_SIZE_OFFSET: usize = 12;
const BLOCK_COUNT_OFFSET: usize = 16;
const GENERATION_OFFSET: usize = 24;
const ID_OFFSET: usize = 32;
const TABLE_ROOT_OFFSET: usize = 48;
const TABLE_HEIGHT_OFFSET: usize = 64;
const INODE_COUNT_OFFSET: usize = 72;
const INODE_COUNT_END: usize = 80;
const CHECKSUM_OFFSET: usize = BLOCK_SIZE - 4;

pub(crate) const POINTER_SIZE: usize = 16;
pub(crate) const POINTERS_PER_BLOCK: u64 = (BLOCK_SIZE / POINTER_SIZE) as u64;
pub(crate) const MAXIMUM_HEIGHT: u8 = 4;

pub(crate) const INODE_SIZE: usize = 128;
pub(crate) const INODES_PER_BLOCK: u64 = (BLOCK_SIZE / INODE_SIZE) as u64;
pub(crate) const ROOT_INODE: u64 = 1;
const HEIGHT_OFFSET: usize = 1;
const SIZE_OFFSET: usize = 8;
pub(crate) const ROOT_POINTER_OFFSET: usize = 16;
const PARENT_OFFSET: usize = 32;
const OWNER_OFFSET: usize = 40;
const MODE_OFFSET: usize = 44;
/// Tells an inode without any rights from one of the first version.
const HAS_OWNER_OFFSET: usize = 46;
const HAS_OWNER_END: usize = 47;
/// 16 TiB, what a tree of the greatest height holds.
pub(crate) const MAXIMUM_FILE_BYTES: u64 = capacity(MAXIMUM_HEIGHT) * BLOCK_SIZE as u64;

pub(crate) const ENTRY_SIZE: usize = 128;
pub(crate) const ENTRIES_PER_BLOCK: u64 = (BLOCK_SIZE / ENTRY_SIZE) as u64;
pub(crate) const MAXIMUM_DIRECTORY_BLOCKS: u64 = 4096;
const NAME_LENGTH_OFFSET: usize = 8;
const ENTRY_KIND_OFFSET: usize = 9;
const ENTRY_KIND_END: usize = 10;
const NAME_OFFSET: usize = 16;

const KIND_FILE: u8 = 1;
const KIND_DIRECTORY: u8 = 2;

pub(crate) fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    let mut number = [0; 4];
    number.copy_from_slice(&bytes[offset..offset + 4]);
    u32::from_le_bytes(number)
}

pub(crate) fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    let mut number = [0; 8];
    number.copy_from_slice(&bytes[offset..offset + 8]);
    u64::from_le_bytes(number)
}

fn put(bytes: &mut [u8], offset: usize, value: &[u8]) {
    bytes[offset..offset + value.len()].copy_from_slice(value);
}

pub(crate) fn is_zero(bytes: &[u8]) -> bool {
    bytes.iter().all(|&byte| byte == 0)
}

/// Data blocks in a full tree. `height` is at most `MAXIMUM_HEIGHT`.
pub(crate) const fn capacity(height: u8) -> u64 {
    POINTERS_PER_BLOCK.pow(height as u32)
}

/// The least height of a tree for `blocks` data blocks. Trees never have a greater one.
pub(crate) fn height_for(blocks: u64) -> u8 {
    (0..MAXIMUM_HEIGHT).find(|&height| capacity(height) >= blocks).unwrap_or(MAXIMUM_HEIGHT)
}

/// The block and the checksum of what it holds. While the block has changes that aren't committed,
/// the checksum has no meaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pointer {
    pub(crate) block: u64,
    pub(crate) checksum: u32,
}

impl Pointer {
    pub(crate) const HOLE: Self = Self { block: 0, checksum: 0 };

    pub(crate) fn is_hole(self) -> bool {
        self.block == 0
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, Damage> {
        let pointer = Self { block: read_u64(bytes, 0), checksum: read_u32(bytes, 8) };
        if read_u32(bytes, 12) != 0 || (pointer.is_hole() && pointer.checksum != 0) {
            return Err(Damage("a pointer has unknown bits"));
        }
        Ok(pointer)
    }

    pub(crate) fn encode(self, bytes: &mut [u8]) {
        put(bytes, 0, &self.block.to_le_bytes());
        put(bytes, 8, &self.checksum.to_le_bytes());
        put(bytes, 12, &[0; 4]);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Tree {
    pub(crate) root: Pointer,
    pub(crate) height: u8,
}

impl Tree {
    pub(crate) const EMPTY: Self = Self { root: Pointer::HOLE, height: 0 };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Superblock {
    pub(crate) block_count: u64,
    pub(crate) generation: u64,
    pub(crate) id: VolumeId,
    pub(crate) table: Tree,
    pub(crate) inode_count: u64,
}

/// What lies in one of the two places for superblocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Candidate {
    Nothing,
    /// The magic is there, but the checksum is wrong. A loss of power during a commit does this.
    Torn,
    OtherVersion(u32),
    Valid(Superblock),
}

impl Superblock {
    pub(crate) const fn place(generation: u64) -> u64 {
        SUPERBLOCKS[(generation % 2) as usize]
    }

    /// Whether the block exists and isn't kept for a superblock.
    pub(crate) fn has_block(&self, block: u64) -> bool {
        block < self.block_count && !SUPERBLOCKS.contains(&block)
    }

    pub(crate) fn table_blocks(&self) -> u64 {
        self.inode_count / INODES_PER_BLOCK
    }

    pub(crate) fn encode(&self, bytes: &mut [u8]) {
        bytes.fill(0);
        put(bytes, 0, &MAGIC);
        put(bytes, VERSION_OFFSET, &VERSION.to_le_bytes());
        put(bytes, BLOCK_SIZE_OFFSET, &(BLOCK_SIZE as u32).to_le_bytes());
        put(bytes, BLOCK_COUNT_OFFSET, &self.block_count.to_le_bytes());
        put(bytes, GENERATION_OFFSET, &self.generation.to_le_bytes());
        put(bytes, ID_OFFSET, &self.id.0);
        self.table.root.encode(&mut bytes[TABLE_ROOT_OFFSET..TABLE_HEIGHT_OFFSET]);
        bytes[TABLE_HEIGHT_OFFSET] = self.table.height;
        put(bytes, INODE_COUNT_OFFSET, &self.inode_count.to_le_bytes());
        let checksum = crc32::checksum(&bytes[..CHECKSUM_OFFSET]);
        put(bytes, CHECKSUM_OFFSET, &checksum.to_le_bytes());
    }

    /// Reads the superblock at `place`. An error means that the checksum is right and yet the
    /// contents break a rule, so no older superblock may stand in for it.
    pub(crate) fn decode(bytes: &[u8], place: u64) -> Result<Candidate, Damage> {
        if bytes[..MAGIC.len()] != MAGIC {
            return Ok(Candidate::Nothing);
        }
        if read_u32(bytes, CHECKSUM_OFFSET) != crc32::checksum(&bytes[..CHECKSUM_OFFSET]) {
            return Ok(Candidate::Torn);
        }
        let version = read_u32(bytes, VERSION_OFFSET);
        if version != VERSION && version != VERSION_WITHOUT_OWNERS {
            return Ok(Candidate::OtherVersion(version));
        }
        if read_u32(bytes, BLOCK_SIZE_OFFSET) as usize != BLOCK_SIZE {
            return Err(Damage("the superblock has another block size"));
        }
        let mut id = [0; 16];
        id.copy_from_slice(&bytes[ID_OFFSET..TABLE_ROOT_OFFSET]);
        let superblock = Self {
            block_count: read_u64(bytes, BLOCK_COUNT_OFFSET),
            generation: read_u64(bytes, GENERATION_OFFSET),
            id: VolumeId(id),
            table: Tree {
                root: Pointer::decode(&bytes[TABLE_ROOT_OFFSET..TABLE_HEIGHT_OFFSET])?,
                height: bytes[TABLE_HEIGHT_OFFSET],
            },
            inode_count: read_u64(bytes, INODE_COUNT_OFFSET),
        };
        if !is_zero(&bytes[TABLE_HEIGHT_OFFSET + 1..INODE_COUNT_OFFSET])
            || !is_zero(&bytes[INODE_COUNT_END..CHECKSUM_OFFSET])
        {
            return Err(Damage("the superblock has unknown bits"));
        }
        if Self::place(superblock.generation) != place {
            return Err(Damage("a superblock lies in the place of the other"));
        }
        superblock.validate()?;
        Ok(Candidate::Valid(superblock))
    }

    fn validate(&self) -> Result<(), Damage> {
        if !(MINIMUM_BLOCKS..=MAXIMUM_BLOCKS).contains(&self.block_count) {
            return Err(Damage("the superblock has an impossible number of blocks"));
        }
        let table_blocks = self.table_blocks();
        if table_blocks == 0
            || table_blocks > self.block_count
            || !self.inode_count.is_multiple_of(INODES_PER_BLOCK)
        {
            return Err(Damage("the superblock has an impossible number of inodes"));
        }
        if self.table.height != height_for(table_blocks) {
            return Err(Damage("the inode table has the wrong height"));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Inode {
    pub(crate) kind: Kind,
    pub(crate) size: u64,
    pub(crate) tree: Tree,
    /// Zero for files.
    pub(crate) parent: u64,
    pub(crate) attributes: Attributes,
}

impl Inode {
    pub(crate) const fn empty(kind: Kind, directory: u64, attributes: Attributes) -> Self {
        let parent = match kind {
            Kind::File => 0,
            Kind::Directory => directory,
        };
        Self { kind, size: 0, tree: Tree::EMPTY, parent, attributes }
    }

    pub(crate) fn status(&self, node: NodeId) -> Status {
        Status { node, kind: self.kind, size: self.size, attributes: self.attributes }
    }

    /// Data blocks up to the size, with holes.
    pub(crate) fn blocks(&self) -> u64 {
        self.size.div_ceil(BLOCK_SIZE as u64)
    }

    /// `None` stands for a free inode.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Option<Self>, Damage> {
        let kind = match bytes[0] {
            0 if is_zero(bytes) => return Ok(None),
            KIND_FILE => Kind::File,
            KIND_DIRECTORY => Kind::Directory,
            _ => return Err(Damage("an inode has an unknown kind")),
        };
        if !is_zero(&bytes[HEIGHT_OFFSET + 1..SIZE_OFFSET]) || !is_zero(&bytes[HAS_OWNER_END..]) {
            return Err(Damage("an inode has unknown bits"));
        }
        let inode = Self {
            kind,
            size: read_u64(bytes, SIZE_OFFSET),
            tree: Tree {
                root: Pointer::decode(&bytes[ROOT_POINTER_OFFSET..PARENT_OFFSET])?,
                height: bytes[HEIGHT_OFFSET],
            },
            parent: read_u64(bytes, PARENT_OFFSET),
            attributes: decode_attributes(bytes)?,
        };
        let has_valid_size = match kind {
            Kind::File => inode.size <= MAXIMUM_FILE_BYTES,
            Kind::Directory => {
                inode.size.is_multiple_of(BLOCK_SIZE as u64)
                    && inode.blocks() <= MAXIMUM_DIRECTORY_BLOCKS
            }
        };
        if !has_valid_size {
            return Err(Damage("an inode has an impossible size"));
        }
        if inode.tree.height != height_for(inode.blocks()) {
            return Err(Damage("a tree has the wrong height for its size"));
        }
        if inode.size == 0 && !inode.tree.root.is_hole() {
            return Err(Damage("an empty file or directory has blocks"));
        }
        if (kind == Kind::Directory) != (inode.parent != 0) {
            return Err(Damage("an inode has a wrong parent"));
        }
        Ok(Some(inode))
    }

    pub(crate) fn encode(&self, bytes: &mut [u8]) {
        bytes.fill(0);
        bytes[0] = kind_number(self.kind);
        self.tree.root.encode(&mut bytes[ROOT_POINTER_OFFSET..PARENT_OFFSET]);
        set_inode_size(bytes, self.size);
        set_inode_parent(bytes, self.parent);
        set_inode_attributes(bytes, self.attributes);
    }
}

fn decode_attributes(bytes: &[u8]) -> Result<Attributes, Damage> {
    let attributes = Attributes {
        owner: read_u32(bytes, OWNER_OFFSET),
        mode: u16::from_le_bytes([bytes[MODE_OFFSET], bytes[MODE_OFFSET + 1]]),
    };
    match bytes[HAS_OWNER_OFFSET] {
        1 if attributes.mode & !Attributes::MODE_BITS == 0 => Ok(attributes),
        0 if is_zero(&bytes[OWNER_OFFSET..HAS_OWNER_OFFSET]) => Ok(Attributes::DEFAULT),
        _ => Err(Damage("an inode has an impossible owner or mode")),
    }
}

/// Changes the size of an inode and the height that belongs to it.
pub(crate) fn set_inode_size(bytes: &mut [u8], size: u64) {
    bytes[HEIGHT_OFFSET] = height_for(size.div_ceil(BLOCK_SIZE as u64));
    put(bytes, SIZE_OFFSET, &size.to_le_bytes());
}

pub(crate) fn set_inode_parent(bytes: &mut [u8], parent: u64) {
    put(bytes, PARENT_OFFSET, &parent.to_le_bytes());
}

pub(crate) fn set_inode_attributes(bytes: &mut [u8], attributes: Attributes) {
    put(bytes, OWNER_OFFSET, &attributes.owner.to_le_bytes());
    put(bytes, MODE_OFFSET, &attributes.mode.to_le_bytes());
    bytes[HAS_OWNER_OFFSET] = 1;
}

const fn kind_number(kind: Kind) -> u8 {
    match kind {
        Kind::File => KIND_FILE,
        Kind::Directory => KIND_DIRECTORY,
    }
}

/// `None` stands for a free entry.
pub(crate) fn decode_entry(bytes: &[u8]) -> Result<Option<Entry>, Damage> {
    let node = read_u64(bytes, 0);
    if node == 0 {
        return if is_zero(bytes) {
            Ok(None)
        } else {
            Err(Damage("a free directory entry isn't empty"))
        };
    }
    let kind = match bytes[ENTRY_KIND_OFFSET] {
        KIND_FILE => Kind::File,
        KIND_DIRECTORY => Kind::Directory,
        _ => return Err(Damage("a directory entry has an unknown kind")),
    };
    const WRONG_NAME: Damage = Damage("a directory entry has a wrong name");
    let end = NAME_OFFSET + usize::from(bytes[NAME_LENGTH_OFFSET]);
    let name = bytes.get(NAME_OFFSET..end).ok_or(WRONG_NAME)?;
    let name = core::str::from_utf8(name).map_err(|_| WRONG_NAME)?;
    let name = Name::new(name).map_err(|_| WRONG_NAME)?;
    if !is_zero(&bytes[ENTRY_KIND_END..NAME_OFFSET]) || !is_zero(&bytes[end..]) {
        return Err(Damage("a directory entry has unknown bits"));
    }
    Ok(Some(Entry::new(name, NodeId(node), kind)))
}

pub(crate) fn encode_entry(entry: &Entry, bytes: &mut [u8]) {
    bytes.fill(0);
    put(bytes, 0, &entry.node.0.to_le_bytes());
    // A name has at most `NAME_BYTES` bytes.
    bytes[NAME_LENGTH_OFFSET] = entry.name().len() as u8;
    bytes[ENTRY_KIND_OFFSET] = kind_number(entry.kind);
    put(bytes, NAME_OFFSET, entry.padded_name());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heights_are_the_least_that_hold_the_blocks() {
        for (blocks, height) in
            [(0, 0), (1, 0), (2, 1), (256, 1), (257, 2), (65536, 2), (65537, 3), (1 << 32, 4)]
        {
            assert_eq!(height_for(blocks), height, "{blocks}");
        }
        assert_eq!(MAXIMUM_FILE_BYTES, 16 << 40);
    }

    #[test]
    fn the_superblock_has_the_documented_layout() {
        let superblock = Superblock {
            block_count: 5000,
            generation: 7,
            id: VolumeId([9; 16]),
            table: Tree { root: Pointer { block: 11, checksum: 0x0102_0304 }, height: 1 },
            inode_count: 64,
        };
        let mut bytes = [0xa5; BLOCK_SIZE];
        superblock.encode(&mut bytes);
        assert_eq!(&bytes[..16], b"MarrowFS\x02\0\0\0\0\x10\0\0");
        assert_eq!((read_u64(&bytes, 16), read_u64(&bytes, 24)), (5000, 7));
        assert_eq!(&bytes[32..48], &[9; 16]);
        assert_eq!((read_u64(&bytes, 48), read_u32(&bytes, 56)), (11, 0x0102_0304));
        assert_eq!((bytes[64], read_u64(&bytes, 72)), (1, 64));
        assert_eq!(read_u32(&bytes, 4092), crc32::checksum(&bytes[..4092]));
        assert_eq!(Superblock::decode(&bytes, 256), Ok(Candidate::Valid(superblock)));
        assert!(Superblock::decode(&bytes, 0).is_err());
    }

    #[test]
    fn inodes_and_entries_have_the_documented_layout() {
        let inode = Inode {
            kind: Kind::Directory,
            size: 8192,
            tree: Tree { root: Pointer { block: 300, checksum: 5 }, height: 1 },
            parent: 44,
            attributes: Attributes { owner: 1000, mode: 0o604 },
        };
        let mut bytes = [0xa5; INODE_SIZE];
        inode.encode(&mut bytes);
        assert_eq!((bytes[0], bytes[1]), (2, 1));
        assert_eq!((read_u64(&bytes, 8), read_u64(&bytes, 16)), (8192, 300));
        assert_eq!((read_u32(&bytes, 24), read_u64(&bytes, 32)), (5, 44));
        assert_eq!((read_u32(&bytes, 40), read_u32(&bytes, 44)), (1000, 1 << 16 | 0o604));
        assert_eq!(Inode::decode(&bytes), Ok(Some(inode)));
        bytes[45] = 0x80;
        assert!(Inode::decode(&bytes).is_err(), "the mode has an unknown bit");
        bytes[40..48].fill(0);
        let old = Inode { attributes: Attributes::DEFAULT, ..inode };
        assert_eq!(Inode::decode(&bytes), Ok(Some(old)));
        bytes[40] = 1;
        assert!(Inode::decode(&bytes).is_err(), "an old inode has an owner");

        let entry = Entry::new(Name::new("naïve").unwrap(), NodeId(77), Kind::File);
        let mut bytes = [0xa5; ENTRY_SIZE];
        encode_entry(&entry, &mut bytes);
        assert_eq!((read_u64(&bytes, 0), bytes[8], bytes[9]), (77, 6, 1));
        assert_eq!(&bytes[16..23], "naïve\0".as_bytes());
        assert_eq!(decode_entry(&bytes), Ok(Some(entry)));
    }
}
