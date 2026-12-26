use super::inodes::InodePlace;
use super::trees::Depth;
use super::{KEPT_BLOCKS, PATH_BLOCKS, Result, Status, Volume, WRITE_OVERHEAD_BLOCKS};
use crate::error::{Damage, Error};
use crate::layout::{Inode, MAXIMUM_FILE_BYTES, height_for};
use crate::{Attributes, BLOCK_SIZE, BlockDevice, NodeId, WRITE_BYTES};

const BLOCK_BYTES: u64 = BLOCK_SIZE as u64;

/// The part of an access that lies in one block.
struct Piece {
    /// Of the block in the file.
    index: u64,
    start: usize,
    length: usize,
}

impl Piece {
    /// The first piece of a range that isn't empty.
    fn first(offset: u64, length: usize) -> Self {
        let start = (offset % BLOCK_BYTES) as usize;
        Self { index: offset / BLOCK_BYTES, start, length: length.min(BLOCK_SIZE - start) }
    }

    fn depth(&self) -> Depth {
        if self.length == BLOCK_SIZE { Depth::Pointers } else { Depth::Data }
    }
}

impl<D: BlockDevice> Volume<D> {
    pub fn status(&mut self, node: NodeId) -> Result<Status, D> {
        let inode = self.inode(node)?;
        Ok(inode.status(node))
    }

    /// Returns how many bytes were read, which are less than asked for only at the end of the file.
    pub fn read_at(&mut self, file: NodeId, offset: u64, buffer: &mut [u8]) -> Result<usize, D> {
        let inode = self.file(file)?;
        let rest = usize::try_from(inode.size.saturating_sub(offset)).unwrap_or(usize::MAX);
        let length = buffer.len().min(rest);
        let end = (offset.saturating_add(length as u64)).div_ceil(BLOCK_BYTES);
        let mut done = 0;
        while done < length {
            let piece = Piece::first(offset + done as u64, length - done);
            let target = &mut buffer[done..done + piece.length];
            match self.load_leaf(inode.tree, piece.index, end)? {
                Some(slot) => {
                    target.copy_from_slice(&self.cache.bytes(slot)[piece.start..][..piece.length])
                }
                None => target.fill(0),
            }
            done += piece.length;
        }
        Ok(length)
    }

    /// Writes at most `WRITE_BYTES` and returns how many. Bytes between the old end of the file and
    /// `offset` read as zeros.
    pub fn write_at(&mut self, file: NodeId, offset: u64, data: &[u8]) -> Result<usize, D> {
        self.prepare_change()?;
        let inode = self.file(file)?;
        let data = &data[..data.len().min(WRITE_BYTES)];
        if data.is_empty() {
            return Ok(0);
        }
        let end = offset
            .checked_add(data.len() as u64)
            .filter(|&end| end <= MAXIMUM_FILE_BYTES)
            .ok_or(Error::FileTooLarge)?;
        let data_blocks = end.div_ceil(BLOCK_BYTES) - offset / BLOCK_BYTES;
        self.reserve(data_blocks + WRITE_OVERHEAD_BLOCKS, KEPT_BLOCKS)?;

        let place = self.prepare_inode(file)?;
        let mut done = 0;
        while done < data.len() {
            let piece = Piece::first(offset + done as u64, data.len() - done);
            self.prepare_path(place.tree(inode.tree.height), piece.index, piece.depth())?;
            done += piece.length;
        }
        let result = self.store(place, &inode, offset, data);
        self.finish(result)?;
        Ok(data.len())
    }

    fn store(
        &mut self,
        place: InodePlace,
        inode: &Inode,
        offset: u64,
        data: &[u8],
    ) -> core::result::Result<(), Damage> {
        let size = inode.size.max(offset + data.len() as u64);
        let mut tree = place.tree(inode.tree.height);
        self.grow(&mut tree, height_for(size.div_ceil(BLOCK_BYTES)))?;
        let mut done = 0;
        while done < data.len() {
            let piece = Piece::first(offset + done as u64, data.len() - done);
            let slot = self.change_leaf(tree, piece.index, piece.depth())?;
            self.cache.bytes_mut(slot)[piece.start..][..piece.length]
                .copy_from_slice(&data[done..done + piece.length]);
            done += piece.length;
        }
        self.set_size(place, size);
        Ok(())
    }

    /// Changes the owner and mode of a file or directory.
    pub fn set_attributes(&mut self, node: NodeId, attributes: Attributes) -> Result<(), D> {
        if attributes.mode & !Attributes::MODE_BITS != 0 {
            return Err(Error::InvalidMode);
        }
        self.prepare_change()?;
        if self.inode(node)?.attributes == attributes {
            return Ok(());
        }
        self.reserve(PATH_BLOCKS, 0)?;
        let place = self.prepare_inode(node)?;
        self.set_inode_attributes(place, attributes);
        self.finish(Ok(()))
    }

    /// Cuts a file to zero bytes.
    pub fn truncate(&mut self, file: NodeId) -> Result<(), D> {
        self.prepare_change()?;
        if self.file(file)?.size == 0 {
            return Ok(());
        }
        self.reserve(PATH_BLOCKS, 0)?;
        let place = self.prepare_inode(file)?;
        let detached = self.detach_tree(place);
        let tree = self.finish(detached)?;
        self.release_tree(tree);
        Ok(())
    }
}
