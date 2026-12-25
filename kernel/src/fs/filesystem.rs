//! The operations behind the calls, on a volume.

use super::error::{VolumeError, for_program};
use super::open_files::OpenFile;
use super::path::Path;
use crate::drivers::block::BlockError;
use abi::limits::TRANSFER_BYTES;
use abi::{Error, OpenFlags};
use alloc::vec::Vec;
use marrowfs::{BlockDevice, Entry, Kind, Name, NodeId, Options, Status, Volume};

const _: () = assert!(TRANSFER_BYTES <= marrowfs::WRITE_BYTES);

pub struct FileSystem<Device: BlockDevice<Error = BlockError>> {
    volume: Volume<Device>,
    /// What programs read and write passes through here, [`TRANSFER_BYTES`] at a time.
    transfer: Vec<u8>,
    /// The last commit before the failure that was reported last.
    reported_generation: Option<u64>,
}

impl<Device: BlockDevice<Error = BlockError>> FileSystem<Device> {
    /// Allocates all memory that the filesystem will ever need.
    pub fn mount(device: Device) -> Result<Self, VolumeError> {
        let mut transfer = Vec::new();
        transfer.try_reserve_exact(TRANSFER_BYTES).map_err(|_| VolumeError::OutOfMemory)?;
        transfer.resize(TRANSFER_BYTES, 0);
        let volume = Volume::mount(device, Options::default())?;
        Ok(Self { volume, transfer, reported_generation: None })
    }

    pub fn volume(&mut self) -> &mut Volume<Device> {
        &mut self.volume
    }

    fn resolve(&mut self, path: Path) -> Result<Status, VolumeError> {
        let root = self.volume.status(Volume::<Device>::ROOT)?;
        path.names().try_fold(root, |directory, name| self.volume.lookup(directory.node, name))
    }

    /// `None` if there is nothing with this name.
    fn find(&mut self, directory: NodeId, name: Name) -> Result<Option<Status>, VolumeError> {
        match self.volume.lookup(directory, name) {
            Ok(status) => Ok(Some(status)),
            Err(VolumeError::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn open(&mut self, path: Path, flags: OpenFlags) -> Result<OpenFile, Error> {
        let Some((directory, name)) = path.split_last() else {
            let root = self.status(path)?;
            return self.open_existing(&root, flags);
        };
        let directory = self.status(directory)?.node;
        if let Some(status) = self.find(directory, name).map_err(for_program)? {
            return self.open_existing(&status, flags);
        }
        if !flags.contains(OpenFlags::CREATE) {
            return Err(Error::NotFound);
        }
        let node = self.volume.create(directory, name, Kind::File).map_err(for_program)?;
        Ok(OpenFile { node, kind: Kind::File, flags, position: 0 })
    }

    fn open_existing(&mut self, status: &Status, flags: OpenFlags) -> Result<OpenFile, Error> {
        let Status { node, kind, .. } = *status;
        if flags.contains(OpenFlags::EXCLUSIVE) {
            return Err(Error::AlreadyExists);
        }
        if kind == Kind::Directory && flags != OpenFlags::READ {
            return Err(Error::IsDirectory);
        }
        if flags.contains(OpenFlags::WRITE) && self.volume.is_read_only() {
            return Err(Error::ReadOnly);
        }
        if flags.contains(OpenFlags::TRUNCATE) {
            self.volume.truncate(node).map_err(for_program)?;
        }
        Ok(OpenFile { node, kind, flags, position: 0 })
    }

    /// Reads at the position of the file. Fewer than `byte_length` bytes, which must be at most
    /// [`TRANSFER_BYTES`], are there only at its end.
    pub fn read(&mut self, file: &OpenFile, byte_length: usize) -> Result<&[u8], Error> {
        let buffer = &mut self.transfer[..byte_length];
        let count = self.volume.read_at(file.node, file.position, buffer).map_err(for_program)?;
        Ok(&buffer[..count])
    }

    /// Where the data for [`Self::write`] must be put before.
    pub fn transfer_buffer(&mut self, byte_length: usize) -> &mut [u8] {
        &mut self.transfer[..byte_length]
    }

    /// Writes all of the first `byte_length` bytes in the transfer buffer and returns the position
    /// behind them.
    pub fn write(&mut self, file: &OpenFile, byte_length: usize) -> Result<u64, Error> {
        let start = if file.flags.contains(OpenFlags::APPEND) {
            self.status_of(file.node)?.size
        } else {
            file.position
        };
        let data = &self.transfer[..byte_length];
        let count = self.volume.write_at(file.node, start, data).map_err(for_program)?;
        Ok(start + count as u64)
    }

    pub fn status(&mut self, path: Path) -> Result<Status, Error> {
        self.resolve(path).map_err(for_program)
    }

    pub fn status_of(&mut self, node: NodeId) -> Result<Status, Error> {
        self.volume.status(node).map_err(for_program)
    }

    /// The next entry at the position of a directory, and the position behind it.
    pub fn read_directory(&mut self, directory: &OpenFile) -> Result<Option<(Entry, u64)>, Error> {
        self.volume.read_directory(directory.node, directory.position).map_err(for_program)
    }

    pub fn make_directory(&mut self, path: Path) -> Result<(), Error> {
        let (directory, name) = path.split_last().ok_or(Error::AlreadyExists)?;
        let directory = self.status(directory)?.node;
        self.volume.create(directory, name, Kind::Directory).map(drop).map_err(for_program)
    }

    pub fn remove(&mut self, path: Path, is_open: impl Fn(NodeId) -> bool) -> Result<(), Error> {
        let (directory, name) = path.split_last().ok_or(Error::Busy)?;
        let directory = self.status(directory)?.node;
        let target = self.volume.lookup(directory, name).map_err(for_program)?;
        if is_open(target.node) {
            return Err(Error::Busy);
        }
        self.volume.remove(directory, name).map_err(for_program)
    }

    /// What is moved may be open, because only its path changes.
    pub fn rename(
        &mut self,
        old: Path,
        new: Path,
        is_open: impl Fn(NodeId) -> bool,
    ) -> Result<(), Error> {
        let (old_directory, old_name) = old.split_last().ok_or(Error::Busy)?;
        let old_directory = self.status(old_directory)?.node;
        let source = self.volume.lookup(old_directory, old_name).map_err(for_program)?;
        let (new_directory, new_name) = new.split_last().ok_or(Error::AlreadyExists)?;
        let new_directory = self.status(new_directory)?.node;
        let target = self.find(new_directory, new_name).map_err(for_program)?;
        let is_replaced = |target: &Status| {
            target.node != source.node && (source.kind, target.kind) == (Kind::File, Kind::File)
        };
        if target.is_some_and(|target| is_replaced(&target) && is_open(target.node)) {
            return Err(Error::Busy);
        }
        self.volume.rename(old_directory, old_name, new_directory, new_name).map_err(for_program)
    }

    pub fn sync(&mut self) -> Result<(), Error> {
        self.volume.sync().map_err(for_program)
    }

    /// Commits if there are changes. Returns an error only once until a commit has succeeded again,
    /// whoever caused that.
    pub fn commit_changes(&mut self) -> Result<(), VolumeError> {
        if !self.volume.has_changes() {
            return Ok(());
        }
        let result = self.volume.sync();
        let generation = Some(self.volume.generation());
        if result.is_err() && self.reported_generation != generation {
            self.reported_generation = generation;
            return result;
        }
        Ok(())
    }

    /// Reads a whole file that could be a program, into memory from `allocate`.
    pub fn read_program(
        &mut self,
        path: Path,
        most_bytes: usize,
        allocate: impl FnOnce(usize) -> Option<Vec<u8>>,
    ) -> Result<Vec<u8>, Error> {
        let Status { node, kind, size } = self.status(path)?;
        if kind == Kind::Directory {
            return Err(Error::IsDirectory);
        }
        let byte_length = usize::try_from(size).ok().filter(|size| *size <= most_bytes);
        let mut contents =
            allocate(byte_length.ok_or(Error::BadExecutable)?).ok_or(Error::OutOfMemory)?;
        let count = self.volume.read_at(node, 0, &mut contents).map_err(for_program)?;
        contents.truncate(count);
        Ok(contents)
    }
}

#[cfg(test)]
mod tests;
