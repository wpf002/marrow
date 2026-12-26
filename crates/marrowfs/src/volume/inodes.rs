use super::commit::TABLE_RANK;
use super::trees::{ChangingTree, Depth};
use super::{LOST_BLOCK, Result, Volume};
use crate::cache::Place;
use crate::error::{Damage, Error};
use crate::layout::{
    INODE_SIZE, INODES_PER_BLOCK, Inode, ROOT_INODE, ROOT_POINTER_OFFSET, Tree, height_for,
    set_inode_attributes, set_inode_parent, set_inode_size,
};
use crate::name::Entry;
use crate::volume::commit::FILE_RANK;
use crate::{Attributes, BlockDevice, Kind, NodeId};

/// An inode in a block that was prepared for changes.
#[derive(Clone, Copy)]
pub(super) struct InodePlace {
    slot: usize,
    offset: usize,
}

impl InodePlace {
    pub(super) fn tree(self, height: u8) -> ChangingTree {
        let root = Place::Block { slot: self.slot, offset: self.offset + ROOT_POINTER_OFFSET };
        ChangingTree { root, height, rank: FILE_RANK }
    }
}

fn offset_in_block(node: u64) -> usize {
    (node % INODES_PER_BLOCK) as usize * INODE_SIZE
}

impl<D: BlockDevice> Volume<D> {
    fn table(&self) -> ChangingTree {
        let height = self.superblock.table.height;
        ChangingTree { root: Place::Superblock, height, rank: TABLE_RANK }
    }

    /// Reads an inode, which is `None` if it is free or doesn't exist.
    pub(super) fn find_inode(&mut self, node: u64) -> Result<Option<Inode>, D> {
        if node >= self.superblock.inode_count {
            return Ok(None);
        }
        let blocks = self.superblock.table_blocks();
        let slot = self
            .load_leaf(self.superblock.table, node / INODES_PER_BLOCK, blocks)?
            .ok_or(Error::Corrupted("the inode table has a hole"))?;
        let bytes = &self.cache.bytes(slot)[offset_in_block(node)..][..INODE_SIZE];
        Ok(Inode::decode(bytes)?)
    }

    pub(super) fn inode(&mut self, node: NodeId) -> Result<Inode, D> {
        self.find_inode(node.0)?.ok_or(Error::NotFound)
    }

    pub(super) fn file(&mut self, node: NodeId) -> Result<Inode, D> {
        let inode = self.inode(node)?;
        if inode.kind == Kind::File { Ok(inode) } else { Err(Error::IsDirectory) }
    }

    pub(super) fn directory(&mut self, node: NodeId) -> Result<Inode, D> {
        let inode = self.inode(node)?;
        if inode.kind == Kind::Directory { Ok(inode) } else { Err(Error::NotDirectory) }
    }

    /// Reads the inode that an entry of `directory` leads to.
    pub(super) fn entry_target(&mut self, directory: NodeId, entry: &Entry) -> Result<Inode, D> {
        let inode = self
            .find_inode(entry.node.0)?
            .ok_or(Error::Corrupted("a directory entry leads to a free inode"))?;
        if inode.kind != entry.kind {
            return Err(Error::Corrupted("a directory entry has another kind than its inode"));
        }
        if entry.node == Self::ROOT
            || (inode.kind == Kind::Directory && inode.parent != directory.0)
        {
            return Err(Error::Corrupted("a directory has an entry in another than its parent"));
        }
        Ok(inode)
    }

    /// Prepares the block with an inode for changes.
    pub(super) fn prepare_inode(&mut self, node: NodeId) -> Result<InodePlace, D> {
        let slot = self
            .prepare_path(self.table(), node.0 / INODES_PER_BLOCK, Depth::Data)?
            .ok_or(LOST_BLOCK)?;
        Ok(InodePlace { slot, offset: offset_in_block(node.0) })
    }

    /// Finds the first free inode. It can be the one after the last, for which the table has to
    /// grow.
    pub(super) fn find_free_inode(&mut self) -> Result<NodeId, D> {
        while self.first_free_inode < self.superblock.inode_count
            && self.find_inode(self.first_free_inode)?.is_some()
        {
            self.first_free_inode += 1;
        }
        Ok(NodeId(self.first_free_inode))
    }

    /// Prepares the way to an inode that `find_free_inode` has found.
    pub(super) fn prepare_new_inode(&mut self, node: NodeId) -> Result<(), D> {
        self.prepare_path(self.table(), node.0 / INODES_PER_BLOCK, Depth::Data)?;
        Ok(())
    }

    pub(super) fn add_inode(
        &mut self,
        node: NodeId,
        inode: &Inode,
    ) -> core::result::Result<(), Damage> {
        let mut table = self.table();
        if node.0 >= self.superblock.inode_count {
            self.superblock.inode_count += INODES_PER_BLOCK;
            let height = height_for(self.superblock.table_blocks());
            self.grow(&mut table, height)?;
            self.superblock.table.height = height;
        }
        let slot = self.change_leaf(table, node.0 / INODES_PER_BLOCK, Depth::Data)?;
        inode.encode(self.inode_bytes(InodePlace { slot, offset: offset_in_block(node.0) }));
        self.first_free_inode = node.0 + 1;
        self.used_inodes += 1;
        Ok(())
    }

    fn inode_bytes(&mut self, place: InodePlace) -> &mut [u8] {
        &mut self.cache.bytes_mut(place.slot)[place.offset..place.offset + INODE_SIZE]
    }

    pub(super) fn set_size(&mut self, place: InodePlace, size: u64) {
        set_inode_size(self.inode_bytes(place), size);
    }

    pub(super) fn set_inode_attributes(&mut self, place: InodePlace, attributes: Attributes) {
        set_inode_attributes(self.inode_bytes(place), attributes);
    }

    pub(super) fn set_parent(&mut self, place: InodePlace, parent: NodeId) {
        set_inode_parent(self.inode_bytes(place), parent.0);
    }

    /// Takes the tree away from an inode and returns it.
    pub(super) fn detach_tree(&mut self, place: InodePlace) -> core::result::Result<Tree, Damage> {
        let inode = Inode::decode(self.inode_bytes(place))?.ok_or(LOST_BLOCK)?;
        Inode { size: 0, tree: Tree::EMPTY, ..inode }.encode(self.inode_bytes(place));
        Ok(inode.tree)
    }

    /// Frees an inode and all its blocks. If only the root directory is left, the table shrinks to
    /// its first block, which was prepared then.
    pub(super) fn remove_inode(
        &mut self,
        node: NodeId,
        place: InodePlace,
    ) -> core::result::Result<(), Damage> {
        let tree = self.detach_tree(place)?;
        self.inode_bytes(place).fill(0);
        self.first_free_inode = self.first_free_inode.min(node.0);
        self.used_inodes -= 1;
        if self.is_only_root_left() {
            self.keep_first_leaf(self.table())?;
            self.superblock.table.height = 0;
            self.superblock.inode_count = INODES_PER_BLOCK;
            self.first_free_inode = ROOT_INODE + 1;
        }
        self.release_tree(tree);
        Ok(())
    }

    fn is_only_root_left(&self) -> bool {
        self.used_inodes == 1
    }
}
