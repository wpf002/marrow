use alloc::vec::Vec;

use super::walk::Extent;
use super::{Result, Volume};
use crate::error::{Error, OutOfMemory};
use crate::layout::{Inode, is_zero};
use crate::space::Bitmap;
use crate::{BLOCK_SIZE, BlockDevice, Kind, NAME_BYTES, NodeId};

/// What a volume holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Summary {
    pub files: u64,
    /// With the root.
    pub directories: u64,
    /// The sizes of all files together.
    pub bytes: u64,
}

impl<D: BlockDevice> Volume<D> {
    /// Reads everything and compares it with the rules of the format. It allocates a bitmap of all
    /// blocks, one of all inodes, and room for the names of one directory at a time.
    pub fn check(&mut self) -> Result<Summary, D> {
        let mut used = Bitmap::new(self.superblock.block_count)?;
        let census = self.walk(&mut used, Extent::Everything)?;
        if self.damage.is_none()
            && (0..self.superblock.block_count)
                .any(|block| used.contains(block) && !self.space.is_used(block))
        {
            return Err(Error::Corrupted("a block in use is taken for a free one"));
        }
        let mut seen = Bitmap::new(self.superblock.inode_count)?;
        seen.insert(Self::ROOT.0);
        for node in 0..self.superblock.inode_count {
            match self.find_inode(node)? {
                Some(inode) if inode.kind == Kind::Directory => {
                    self.check_entries(NodeId(node), &inode, &mut seen)?;
                }
                Some(file) => self.check_end(&file)?,
                None => {}
            }
        }
        self.check_ways_to_root(&mut seen, census.directories)?;
        Ok(Summary { files: census.files, directories: census.directories, bytes: census.bytes })
    }

    /// Checks that each entry leads to an inode that no other entry leads to, and that no name comes
    /// twice.
    fn check_entries(
        &mut self,
        node: NodeId,
        directory: &Inode,
        seen: &mut Bitmap,
    ) -> Result<(), D> {
        let mut names: Vec<[u8; NAME_BYTES]> = Vec::new();
        let mut cursor = 0;
        while let Some((index, entry)) = self.next_entry(directory, cursor)? {
            self.entry_target(node, &entry)?;
            if !seen.insert(entry.node.0) {
                return Err(Error::Corrupted("an inode has two directory entries"));
            }
            names.try_reserve(1).map_err(|_| OutOfMemory)?;
            names.push(*entry.padded_name());
            cursor = index + 1;
        }
        names.sort_unstable();
        if names.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(Error::Corrupted("a directory has a name twice"));
        }
        Ok(())
    }

    /// Checks that the last block of a file has only zeros behind the end of the file.
    fn check_end(&mut self, file: &Inode) -> Result<(), D> {
        let used_bytes = (file.size % BLOCK_SIZE as u64) as usize;
        if used_bytes == 0 {
            return Ok(());
        }
        let blocks = file.blocks();
        if let Some(slot) = self.load_leaf(file.tree, blocks - 1, blocks)?
            && !is_zero(&self.cache.bytes(slot)[used_bytes..])
        {
            return Err(Error::Corrupted("a file has data behind its end"));
        }
        Ok(())
    }

    /// Checks that every inode has an entry, and that the parents of every directory lead to the
    /// root, because directories that contain each other have entries too. `seen` is used again to
    /// mark the directories for which that is known.
    fn check_ways_to_root(&mut self, seen: &mut Bitmap, directories: u64) -> Result<(), D> {
        for node in 0..self.superblock.inode_count {
            if self.find_inode(node)?.is_some() && !seen.contains(node) {
                return Err(Error::Corrupted("an inode has no directory entry"));
            }
        }
        seen.clear_all();
        seen.insert(Self::ROOT.0);
        for start in 0..self.superblock.inode_count {
            let is_directory =
                self.find_inode(start)?.is_some_and(|inode| inode.kind == Kind::Directory);
            if !is_directory {
                continue;
            }
            let mut steps = 0;
            let mut node = start;
            while !seen.contains(node) {
                steps += 1;
                if steps > directories {
                    return Err(Error::Corrupted("a directory lies inside itself"));
                }
                node = self.inode(NodeId(node))?.parent;
            }
            let mut node = start;
            while seen.insert(node) {
                node = self.inode(NodeId(node))?.parent;
            }
        }
        Ok(())
    }
}
