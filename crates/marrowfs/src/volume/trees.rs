//! Changing trees. The first functions move blocks to new places, which can fail but changes
//! nothing that can be seen. The others work only on blocks that were prepared that way.

use super::reading::pointer_offset;
use super::{LOST_BLOCK, Result, Volume};
use crate::BlockDevice;
use crate::cache::Place;
use crate::error::Damage;
use crate::layout::{POINTER_SIZE, POINTERS_PER_BLOCK, Pointer, Tree, capacity};

/// A tree whose root pointer lies in a changed block or in the superblock.
#[derive(Clone, Copy)]
pub(super) struct ChangingTree {
    pub(super) root: Place,
    pub(super) height: u8,
    /// The rank of its data blocks.
    pub(super) rank: u8,
}

/// Which blocks on the way to a data block will change.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Depth {
    /// The data block gets entirely new contents.
    Pointers,
    Data,
}

impl<D: BlockDevice> Volume<D> {
    fn pointer_at(&self, place: Place) -> core::result::Result<Pointer, Damage> {
        match place {
            Place::Superblock => Ok(self.superblock.table.root),
            Place::Block { slot, offset } => self.pointer(slot, offset),
        }
    }

    pub(super) fn set_pointer(&mut self, place: Place, pointer: Pointer) {
        match place {
            Place::Superblock => self.superblock.table.root = pointer,
            Place::Block { slot, offset } => {
                pointer.encode(&mut self.cache.bytes_mut(slot)[offset..offset + POINTER_SIZE]);
            }
        }
    }

    /// Gives the block that the pointer at `place` leads to a place that the last commit doesn't
    /// use. Returns its slot, which stays the same until the next commit.
    fn move_block(&mut self, place: Place, pointer: Pointer, rank: u8) -> Result<usize, D> {
        let slot = self.load(pointer)?;
        if !self.cache.is_changed(slot) {
            let block = self.allocate()?;
            self.space.release(pointer.block)?;
            self.cache.move_to(slot, block, place, rank);
            self.set_pointer(place, Pointer { block, checksum: 0 });
        }
        Ok(slot)
    }

    /// Moves the blocks that exist on the way to a data block. Returns the slot of the data block
    /// if it exists and is among them.
    pub(super) fn prepare_path(
        &mut self,
        tree: ChangingTree,
        index: u64,
        depth: Depth,
    ) -> Result<Option<usize>, D> {
        if index >= capacity(tree.height) {
            return Ok(None);
        }
        let mut place = tree.root;
        for level in (0..=tree.height).rev() {
            let pointer = self.pointer_at(place)?;
            if pointer.is_hole() || (level == 0 && depth == Depth::Pointers) {
                return Ok(None);
            }
            let slot = self.move_block(place, pointer, tree.rank + level)?;
            if level == 0 {
                return Ok(Some(slot));
            }
            place = Place::Block { slot, offset: pointer_offset(index, level) };
        }
        Ok(None)
    }

    fn add_block(&mut self, place: Place, rank: u8) -> core::result::Result<usize, Damage> {
        let block = self.allocate()?;
        let slot = self.cache.insert_new(block, place, rank).ok_or(LOST_BLOCK)?;
        self.set_pointer(place, Pointer { block, checksum: 0 });
        Ok(slot)
    }

    /// Puts pointer blocks above the root until the tree has `height`.
    pub(super) fn grow(
        &mut self,
        tree: &mut ChangingTree,
        height: u8,
    ) -> core::result::Result<(), Damage> {
        while tree.height < height {
            tree.height += 1;
            let old_root = self.pointer_at(tree.root)?;
            if old_root.is_hole() {
                continue;
            }
            let slot = self.add_block(tree.root, tree.rank + tree.height)?;
            let place = Place::Block { slot, offset: 0 };
            self.set_pointer(place, old_root);
            if let Some(old_slot) = self.cache.find(old_root.block) {
                self.cache.set_pointer_place(old_slot, place);
            }
        }
        Ok(())
    }

    /// Returns the slot of a data block that will be changed, and fills holes on the way to it. A
    /// block that wasn't prepared is replaced by one of zeros if `depth` says that its contents
    /// don't matter.
    pub(super) fn change_leaf(
        &mut self,
        tree: ChangingTree,
        index: u64,
        depth: Depth,
    ) -> core::result::Result<usize, Damage> {
        let mut place = tree.root;
        for level in (0..=tree.height).rev() {
            let pointer = self.pointer_at(place)?;
            let changed_slot = if pointer.is_hole() {
                None
            } else {
                let slot = self.cache.find(pointer.block);
                slot.filter(|&slot| self.cache.is_changed(slot))
            };
            let slot = match changed_slot {
                Some(slot) => slot,
                None => {
                    if !pointer.is_hole() {
                        if level > 0 || depth == Depth::Data {
                            return Err(LOST_BLOCK);
                        }
                        self.release(pointer.block)?;
                    }
                    self.add_block(place, tree.rank + level)?
                }
            };
            if level == 0 {
                return Ok(slot);
            }
            place = Place::Block { slot, offset: pointer_offset(index, level) };
        }
        Err(LOST_BLOCK)
    }

    /// Releases all blocks of a tree that nothing leads to any more. What can't be read stays
    /// marked as used until the next mount finds that it isn't.
    pub(super) fn release_tree(&mut self, tree: Tree) {
        self.release_subtree(tree.root, tree.height);
    }

    fn release_subtree(&mut self, pointer: Pointer, level: u8) {
        if pointer.is_hole() {
            return;
        }
        if level > 0 {
            for index in 0..POINTERS_PER_BLOCK {
                let Ok(slot) = self.load(pointer) else { return };
                let Ok(child) = self.pointer(slot, pointer_offset(index, 1)) else { return };
                self.release_subtree(child, level - 1);
            }
        }
        // It fails only if the block is free already.
        let _already_free = self.release(pointer.block);
    }

    /// Releases all of a tree but its first data block, which becomes the whole tree. The way to
    /// that block was prepared.
    pub(super) fn keep_first_leaf(
        &mut self,
        tree: ChangingTree,
    ) -> core::result::Result<(), Damage> {
        if tree.height == 0 {
            return Ok(());
        }
        let leaf_slot = self.change_leaf(tree, 0, Depth::Data)?;
        let leaf = Pointer { block: self.cache.block(leaf_slot), checksum: 0 };
        let rest = Tree { root: self.pointer_at(tree.root)?, height: tree.height };
        let mut place = tree.root;
        for level in (1..=tree.height).rev() {
            let block = self.pointer_at(place)?.block;
            let slot = self.cache.find(block).ok_or(LOST_BLOCK)?;
            place = Place::Block { slot, offset: pointer_offset(0, level) };
        }
        self.set_pointer(place, Pointer::HOLE);
        self.release_tree(rest);
        self.set_pointer(tree.root, leaf);
        self.cache.set_pointer_place(leaf_slot, tree.root);
        Ok(())
    }
}
