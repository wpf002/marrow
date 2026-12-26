use super::inodes::InodePlace;
use super::trees::Depth;
use super::{
    CREATE_BLOCKS, KEPT_BLOCKS, LOST_BLOCK, REMOVE_BLOCKS, RENAME_BLOCKS, Result, Status, Volume,
};
use crate::error::{Damage, Error};
use crate::layout::{
    ENTRIES_PER_BLOCK, ENTRY_SIZE, Inode, MAXIMUM_DIRECTORY_BLOCKS, decode_entry, encode_entry,
    height_for,
};
use crate::name::{Entry, Name};
use crate::{Attributes, BLOCK_SIZE, BlockDevice, Kind, NodeId};

/// What a search through a whole directory finds.
struct Search {
    /// The entry with the name, and its number.
    found: Option<(u64, Entry)>,
    has_others: bool,
    /// The first free entry. It can be the one after the last, for which the directory has to
    /// grow.
    free: u64,
}

/// An entry that was prepared for a change.
struct EntryPlace {
    directory: InodePlace,
    /// As it was before the change.
    blocks: u64,
    index: u64,
}

fn entry_count(directory: &Inode) -> u64 {
    directory.blocks() * ENTRIES_PER_BLOCK
}

impl<D: BlockDevice> Volume<D> {
    fn entry(&mut self, directory: &Inode, index: u64) -> Result<Option<Entry>, D> {
        let slot = self
            .load_leaf(directory.tree, index / ENTRIES_PER_BLOCK, directory.blocks())?
            .ok_or(Error::Corrupted("a directory has a hole"))?;
        let offset = (index % ENTRIES_PER_BLOCK) as usize * ENTRY_SIZE;
        Ok(decode_entry(&self.cache.bytes(slot)[offset..offset + ENTRY_SIZE])?)
    }

    /// Finds the first used entry at or after `cursor`, and its number.
    pub(super) fn next_entry(
        &mut self,
        directory: &Inode,
        cursor: u64,
    ) -> Result<Option<(u64, Entry)>, D> {
        for index in cursor..entry_count(directory) {
            if let Some(entry) = self.entry(directory, index)? {
                return Ok(Some((index, entry)));
            }
        }
        Ok(None)
    }

    /// Refuses a directory that has the name twice. Otherwise the caller could have looked at one of
    /// the two before and change the other now.
    fn search(&mut self, directory: &Inode, name: Name) -> Result<Search, D> {
        let count = entry_count(directory);
        let mut search = Search { found: None, has_others: false, free: count };
        for index in 0..count {
            match self.entry(directory, index)? {
                Some(entry) if entry.name() == name.as_str() => {
                    if search.found.replace((index, entry)).is_some() {
                        return Err(Error::Corrupted("a directory has a name twice"));
                    }
                }
                Some(_) => search.has_others = true,
                None => search.free = search.free.min(index),
            }
        }
        Ok(search)
    }

    pub fn lookup(&mut self, directory: NodeId, name: Name) -> Result<Status, D> {
        let inode = self.directory(directory)?;
        let mut cursor = 0;
        while let Some((index, entry)) = self.next_entry(&inode, cursor)? {
            if entry.name() == name.as_str() {
                let target = self.entry_target(directory, &entry)?;
                return Ok(target.status(entry.node));
            }
            cursor = index + 1;
        }
        Err(Error::NotFound)
    }

    /// Returns the next used entry at or after `cursor`, and the cursor behind it. The first cursor
    /// is zero. Entries never move, so a cursor stays right when the directory changes.
    pub fn read_directory(
        &mut self,
        directory: NodeId,
        cursor: u64,
    ) -> Result<Option<(Entry, u64)>, D> {
        let inode = self.directory(directory)?;
        let next = self.next_entry(&inode, cursor)?;
        Ok(next.map(|(index, entry)| (entry, index + 1)))
    }

    /// Makes an empty file or directory.
    pub fn create(
        &mut self,
        directory: NodeId,
        name: Name,
        kind: Kind,
        attributes: Attributes,
    ) -> Result<NodeId, D> {
        if attributes.mode & !Attributes::MODE_BITS != 0 {
            return Err(Error::InvalidMode);
        }
        self.prepare_change()?;
        let inode = self.directory(directory)?;
        let search = self.search(&inode, name)?;
        if search.found.is_some() {
            return Err(Error::AlreadyExists);
        }
        self.require_room(&search)?;
        self.reserve(CREATE_BLOCKS, KEPT_BLOCKS)?;

        let node = self.find_free_inode()?;
        let place = self.prepare_entry(directory, &inode, search.free)?;
        self.prepare_new_inode(node)?;
        let result = self
            .add_inode(node, &Inode::empty(kind, directory.0, attributes))
            .and_then(|()| self.store_entry(&place, Some(&Entry::new(name, node, kind))));
        self.finish(result)?;
        Ok(node)
    }

    fn require_room(&self, search: &Search) -> Result<(), D> {
        if search.free < MAXIMUM_DIRECTORY_BLOCKS * ENTRIES_PER_BLOCK {
            Ok(())
        } else {
            Err(Error::DirectoryFull)
        }
    }

    /// Removes a file or an empty directory.
    pub fn remove(&mut self, directory: NodeId, name: Name) -> Result<(), D> {
        self.prepare_change()?;
        let inode = self.directory(directory)?;
        let search = self.search(&inode, name)?;
        let (index, entry) = search.found.ok_or(Error::NotFound)?;
        let target = self.entry_target(directory, &entry)?;
        if target.kind == Kind::Directory && self.next_entry(&target, 0)?.is_some() {
            return Err(Error::DirectoryNotEmpty);
        }
        self.reserve(REMOVE_BLOCKS, 0)?;

        let place = self.prepare_entry(directory, &inode, index)?;
        let target_place = self.prepare_inode(entry.node)?;
        self.prepare_inode(Self::ROOT)?;
        let result = self
            .clear_entry(&place, search.has_others)
            .and_then(|()| self.remove_inode(entry.node, target_place));
        self.finish(result)
    }

    /// Moves a file or directory. A file replaces another file with the new name.
    pub fn rename(
        &mut self,
        from: NodeId,
        name: Name,
        to: NodeId,
        new_name: Name,
    ) -> Result<(), D> {
        self.prepare_change()?;
        let from_inode = self.directory(from)?;
        let source = self.search(&from_inode, name)?;
        let (index, entry) = source.found.ok_or(Error::NotFound)?;
        self.entry_target(from, &entry)?;
        let to_inode = self.directory(to)?;
        if from == to && name == new_name {
            return Ok(());
        }
        if entry.kind == Kind::Directory && self.is_inside(to, entry.node)? {
            return Err(Error::MoveIntoItself);
        }
        let target = self.search(&to_inode, new_name)?;
        let replaced = match target.found {
            Some((_, replaced)) => Some(self.replaceable(to, &entry, &replaced)?),
            None => None,
        };
        let new_index = match target.found {
            Some((index, _)) => index,
            None if from == to => index,
            None => {
                self.require_room(&target)?;
                target.free
            }
        };
        self.reserve(RENAME_BLOCKS, KEPT_BLOCKS)?;

        let old_place = self.prepare_entry(from, &from_inode, index)?;
        let new_place = self.prepare_entry(to, &to_inode, new_index)?;
        let moved_place = self.prepare_inode(entry.node)?;
        let replaced = match replaced {
            Some(node) => Some((node, self.prepare_inode(node)?)),
            None => None,
        };
        let new_entry = Entry::new(new_name, entry.node, entry.kind);
        let has_others = source.has_others || from == to;
        let result = (|| {
            self.store_entry(&new_place, Some(&new_entry))?;
            if (from, index) != (to, new_index) {
                self.clear_entry(&old_place, has_others)?;
            }
            if entry.kind == Kind::Directory {
                self.set_parent(moved_place, to);
            }
            replaced.map_or(Ok(()), |(node, place)| self.remove_inode(node, place))
        })();
        self.finish(result)
    }

    /// Checks that `entry` may take the place of `replaced`, and returns the node that goes.
    fn replaceable(&mut self, to: NodeId, entry: &Entry, replaced: &Entry) -> Result<NodeId, D> {
        if entry.kind != Kind::File || replaced.kind != Kind::File {
            return Err(Error::AlreadyExists);
        }
        self.entry_target(to, replaced)?;
        if replaced.node == entry.node {
            return Err(Error::Corrupted("a file has two directory entries"));
        }
        Ok(replaced.node)
    }

    /// Whether `node` is `ancestor` or lies below it.
    fn is_inside(&mut self, mut node: NodeId, ancestor: NodeId) -> Result<bool, D> {
        for _ in 0..self.used_inodes {
            if node == ancestor {
                return Ok(true);
            }
            if node == Self::ROOT {
                return Ok(false);
            }
            node = self
                .find_inode(node.0)?
                .filter(|inode| inode.kind == Kind::Directory)
                .map(|inode| NodeId(inode.parent))
                .ok_or(Error::Corrupted("the parent of a directory is none"))?;
        }
        Err(Error::Corrupted("a directory lies inside itself"))
    }

    fn prepare_entry(
        &mut self,
        directory: NodeId,
        inode: &Inode,
        index: u64,
    ) -> Result<EntryPlace, D> {
        let place = self.prepare_inode(directory)?;
        let tree = place.tree(inode.tree.height);
        self.prepare_path(tree, index / ENTRIES_PER_BLOCK, Depth::Data)?;
        Ok(EntryPlace { directory: place, blocks: inode.blocks(), index })
    }

    /// Writes an entry, or frees it. The directory grows by a block if the entry is behind the last.
    fn store_entry(
        &mut self,
        place: &EntryPlace,
        entry: Option<&Entry>,
    ) -> core::result::Result<(), Damage> {
        let block = place.index / ENTRIES_PER_BLOCK;
        let mut tree = place.directory.tree(height_for(place.blocks));
        if block >= place.blocks {
            self.grow(&mut tree, height_for(block + 1))?;
            self.set_size(place.directory, (block + 1) * BLOCK_SIZE as u64);
        }
        let slot = self.change_leaf(tree, block, Depth::Data)?;
        let offset = (place.index % ENTRIES_PER_BLOCK) as usize * ENTRY_SIZE;
        let bytes =
            self.cache.bytes_mut(slot).get_mut(offset..offset + ENTRY_SIZE).ok_or(LOST_BLOCK)?;
        match entry {
            Some(entry) => encode_entry(entry, bytes),
            None => bytes.fill(0),
        }
        Ok(())
    }

    /// Frees an entry. A directory without any other gives back its blocks.
    fn clear_entry(
        &mut self,
        place: &EntryPlace,
        has_others: bool,
    ) -> core::result::Result<(), Damage> {
        if has_others {
            return self.store_entry(place, None);
        }
        let tree = self.detach_tree(place.directory)?;
        self.release_tree(tree);
        Ok(())
    }
}
