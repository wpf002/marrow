//! Walking through everything that the superblock leads to.

use super::{Result, Volume};
use crate::error::Error;
use crate::layout::{POINTERS_PER_BLOCK, Pointer, ROOT_INODE, SUPERBLOCKS, Tree, capacity};
use crate::space::Bitmap;
use crate::volume::reading::pointer_offset;
use crate::{BlockDevice, Kind};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Extent {
    /// Data blocks are marked, but not read.
    Pointers,
    Everything,
}

/// What must be true for a tree.
struct Shape {
    blocks: u64,
    can_have_holes: bool,
    extent: Extent,
}

#[derive(Default)]
pub(super) struct Census {
    pub(super) files: u64,
    pub(super) directories: u64,
    pub(super) bytes: u64,
    /// Zero stands for none.
    first_free_inode: u64,
}

impl Census {
    pub(super) fn used_inodes(&self) -> u64 {
        self.files + self.directories
    }

    pub(super) fn first_free_inode(&self, inode_count: u64) -> u64 {
        if self.first_free_inode == 0 { inode_count } else { self.first_free_inode }
    }
}

impl<D: BlockDevice> Volume<D> {
    /// Reads all inodes and pointers, and marks every block that belongs to something in `used`,
    /// which is empty before. Each block is visited once at most, because a second owner is an
    /// error, so this ends on a damaged volume as well.
    pub(super) fn walk(&mut self, used: &mut Bitmap, extent: Extent) -> Result<Census, D> {
        for place in SUPERBLOCKS {
            used.insert(place);
        }
        let table = self.superblock.table;
        let blocks = self.superblock.table_blocks();
        self.mark_tree(table, &Shape { blocks, can_have_holes: false, extent }, used)?;

        let mut census = Census::default();
        for node in 0..self.superblock.inode_count {
            let inode = self.find_inode(node)?;
            match (node, &inode) {
                (0, None) => continue,
                (0, Some(_)) => return Err(Error::Corrupted("inode 0 is in use")),
                (ROOT_INODE, Some(root))
                    if root.kind == Kind::Directory && root.parent == ROOT_INODE => {}
                (ROOT_INODE, _) => {
                    return Err(Error::Corrupted("there is no root directory"));
                }
                _ => {}
            }
            let Some(inode) = inode else {
                if census.first_free_inode == 0 {
                    census.first_free_inode = node;
                }
                continue;
            };
            let can_have_holes = inode.kind == Kind::File;
            let shape = Shape { blocks: inode.blocks(), can_have_holes, extent };
            self.mark_tree(inode.tree, &shape, used)?;
            match inode.kind {
                Kind::File => census.files += 1,
                Kind::Directory => census.directories += 1,
            }
            if inode.kind == Kind::File {
                census.bytes = census.bytes.saturating_add(inode.size);
            }
        }
        Ok(census)
    }

    fn mark_tree(&mut self, tree: Tree, shape: &Shape, used: &mut Bitmap) -> Result<(), D> {
        self.mark_subtree(tree.root, tree.height, 0, shape, used)
    }

    /// `first` is the number of the first data block below `pointer`.
    fn mark_subtree(
        &mut self,
        pointer: Pointer,
        level: u8,
        first: u64,
        shape: &Shape,
        used: &mut Bitmap,
    ) -> Result<(), D> {
        if pointer.is_hole() {
            return if shape.can_have_holes || first >= shape.blocks {
                Ok(())
            } else {
                Err(Error::Corrupted("a directory or the inode table has a hole"))
            };
        }
        if first >= shape.blocks {
            return Err(Error::Corrupted("a tree goes on behind its end"));
        }
        self.check_range(pointer)?;
        if !used.insert(pointer.block) {
            return Err(Error::Corrupted("a block has two owners"));
        }
        if level == 0 {
            if shape.extent == Extent::Everything {
                self.load(pointer)?;
            }
            return Ok(());
        }
        for position in 0..POINTERS_PER_BLOCK {
            let slot = self.load(pointer)?;
            let child = self.pointer(slot, pointer_offset(position, 1))?;
            let child_first = first + position * capacity(level - 1);
            self.mark_subtree(child, level - 1, child_first, shape, used)?;
        }
        Ok(())
    }
}
