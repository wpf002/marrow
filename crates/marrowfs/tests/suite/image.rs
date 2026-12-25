//! Volumes as bytes. This follows the documented format and shares no code with the crate, so it
//! also shows that the crate keeps to the format.

use marrowfs::{BLOCK_SIZE, BlockDevice, Volume};

use crate::disk::Disk;
use crate::model::mount;

pub const POINTER_SIZE: usize = 16;
pub const INODE_SIZE: usize = 128;
pub const ENTRY_SIZE: usize = 128;
const POINTERS: usize = BLOCK_SIZE / POINTER_SIZE;
const INODES: usize = BLOCK_SIZE / INODE_SIZE;
const SUPERBLOCKS: [usize; 2] = [0, 256];
const MAXIMUM_HEIGHT: u8 = 4;

pub fn number(bytes: &[u8]) -> u64 {
    u64::from_le_bytes(bytes[..8].try_into().unwrap())
}

pub struct Image {
    pub bytes: Vec<u8>,
}

impl Image {
    pub fn block(&mut self, block: usize) -> &mut [u8] {
        &mut self.bytes[block * BLOCK_SIZE..][..BLOCK_SIZE]
    }

    /// The block with the newer superblock.
    pub fn superblock(&mut self) -> usize {
        let [even, odd] = SUPERBLOCKS.map(|place| {
            let block = self.block(place);
            block.starts_with(b"MarrowFS").then(|| number(&block[24..]))
        });
        SUPERBLOCKS[usize::from(odd > even)]
    }

    /// The offsets of the inodes in use and what they are: file (1) or directory (2).
    pub fn inodes(&mut self) -> Vec<(usize, u8)> {
        let superblock = self.superblock() * BLOCK_SIZE;
        let height = self.bytes[superblock + 64];
        let leaves = self.leaves(superblock + 48, height);
        let offsets = leaves
            .iter()
            .flat_map(|leaf| (0..INODES).map(move |index| leaf * BLOCK_SIZE + index * INODE_SIZE));
        offsets.map(|offset| (offset, self.bytes[offset])).filter(|&(_, kind)| kind != 0).collect()
    }

    /// The data blocks of the tree whose root pointer is at `offset`.
    pub fn leaves(&self, offset: usize, height: u8) -> Vec<usize> {
        let mut blocks = vec![number(&self.bytes[offset..]) as usize];
        for _ in 0..height {
            blocks = blocks
                .iter()
                .filter(|&&block| block != 0)
                .flat_map(|block| {
                    (0..POINTERS).map(move |index| block * BLOCK_SIZE + index * POINTER_SIZE)
                })
                .map(|pointer| number(&self.bytes[pointer..]) as usize)
                .collect();
        }
        blocks.retain(|&block| block != 0);
        blocks
    }

    /// Corrects all checksums, so what was changed looks as if it was meant.
    pub fn repair(&mut self) {
        let superblock = self.superblock();
        let mut visited = vec![false; self.bytes.len() / BLOCK_SIZE];
        let start = superblock * BLOCK_SIZE;
        self.repair_tree(start + 48, self.bytes[start + 64], true, &mut visited);
        let block = self.block(superblock);
        let checksum = crc32::checksum(&block[..4092]);
        block[4092..].copy_from_slice(&checksum.to_le_bytes());
    }

    fn repair_tree(&mut self, pointer: usize, height: u8, is_table: bool, visited: &mut [bool]) {
        let block = number(&self.bytes[pointer..]) as usize;
        if block == 0 || block >= visited.len() {
            return;
        }
        let start = block * BLOCK_SIZE;
        if !std::mem::replace(&mut visited[block], true) {
            if (1..=MAXIMUM_HEIGHT).contains(&height) {
                for index in 0..POINTERS {
                    self.repair_tree(start + index * POINTER_SIZE, height - 1, is_table, visited);
                }
            } else if is_table {
                for inode in (0..INODES).map(|index| start + index * INODE_SIZE) {
                    self.repair_tree(inode + 16, self.bytes[inode + 1], false, visited);
                }
            }
        }
        let checksum = crc32::checksum(self.block(block));
        self.bytes[pointer + 8..pointer + 12].copy_from_slice(&checksum.to_le_bytes());
    }

    /// Writes a tree with these data blocks from `next` on, and its root pointer to `pointer`.
    fn write_tree(&mut self, pointer: usize, leaves: &[Vec<u8>], next: &mut usize) -> u8 {
        let mut level = leaves.to_vec();
        for height in 0.. {
            let mut pointers = Vec::new();
            for block in &level {
                self.block(*next).copy_from_slice(block);
                pointers.extend((*next as u64).to_le_bytes());
                pointers.extend(u64::from(crc32::checksum(block)).to_le_bytes());
                *next += 1;
            }
            if level.len() == 1 {
                self.bytes[pointer..pointer + POINTER_SIZE].copy_from_slice(&pointers);
                return height;
            }
            pointers.resize(pointers.len().next_multiple_of(BLOCK_SIZE), 0);
            level = pointers.chunks(BLOCK_SIZE).map(<[u8]>::to_vec).collect();
        }
        unreachable!("the loop ends at the root")
    }
}

fn inode(kind: u8, size: u64, parent: u64) -> [u8; INODE_SIZE] {
    let mut inode = [0; INODE_SIZE];
    inode[0] = kind;
    inode[8..16].copy_from_slice(&size.to_le_bytes());
    inode[32..40].copy_from_slice(&parent.to_le_bytes());
    inode
}

fn entry(node: u64, kind: u8, name: &str) -> [u8; ENTRY_SIZE] {
    let mut entry = [0; ENTRY_SIZE];
    entry[..8].copy_from_slice(&node.to_le_bytes());
    entry[8] = name.len() as u8;
    entry[9] = kind;
    entry[16..16 + name.len()].copy_from_slice(name.as_bytes());
    entry
}

/// A volume with the directory `/full`, which has as many entries as one can have, and the file
/// `/other`.
pub fn with_full_directory() -> Volume<Disk> {
    const ENTRIES: usize = 131_072;
    const BLOCKS: usize = 16_384;
    const FULL: u64 = 2;
    const OTHER: u64 = 3;
    const FIRST_FILE: usize = 4;
    let mut image = Image { bytes: Disk::formatted(BLOCKS).bytes };
    // Block 256 stays free for the other superblock.
    let mut next = 300;

    let entries: Vec<u8> = (0..ENTRIES)
        .flat_map(|index| entry((FIRST_FILE + index) as u64, 1, &format!("file {index}")))
        .collect();
    let leaves: Vec<Vec<u8>> = entries.chunks(BLOCK_SIZE).map(<[u8]>::to_vec).collect();
    let mut root_entries = [entry(FULL, 2, "full"), entry(OTHER, 1, "other")].concat();
    root_entries.resize(BLOCK_SIZE, 0);

    let mut inodes = vec![0; INODE_SIZE];
    inodes.extend(inode(2, BLOCK_SIZE as u64, 1));
    inodes.extend(inode(2, (ENTRIES * ENTRY_SIZE) as u64, 1));
    for _ in 0..ENTRIES + 1 {
        inodes.extend(inode(1, 0, 0));
    }
    inodes.resize(inodes.len().next_multiple_of(BLOCK_SIZE), 0);
    // The trees are written with their root pointers in block 2, and those are copied from there.
    let scratch = 2 * BLOCK_SIZE;
    for (node, leaves) in [(1, &vec![root_entries]), (2, &leaves)] {
        let height = image.write_tree(scratch, leaves, &mut next);
        let inode = &mut inodes[node * INODE_SIZE..];
        inode[1] = height;
        inode[16..32].copy_from_slice(&image.bytes[scratch..scratch + POINTER_SIZE]);
    }
    let table: Vec<Vec<u8>> = inodes.chunks(BLOCK_SIZE).map(<[u8]>::to_vec).collect();
    let height = image.write_tree(48, &table, &mut next);
    image.bytes[64] = height;
    image.bytes[72..80].copy_from_slice(&((table.len() * INODES) as u64).to_le_bytes());
    image.repair();
    let mut volume = mount(Disk::from_bytes(image.bytes));
    volume.check().unwrap();
    assert_eq!(volume.device_mut().block_count(), BLOCKS as u64);
    volume
}
