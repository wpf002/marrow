//! The operations behind the calls, on a volume.

use super::error::{VolumeError, for_program};
use super::open_files::OpenFile;
use super::path::Path;
use crate::drivers::block::BlockError;
use abi::limits::TRANSFER_BYTES;
use abi::{Access, Error, LAST_USER, Mode, OpenFlags, SYSTEM_USER};
use alloc::vec::Vec;
use marrowfs::{Attributes, BlockDevice, Entry, Kind, Name, NodeId, Options, Status, Volume};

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

    fn resolve(&mut self, user: u32, path: Path) -> Result<Status, Error> {
        let root = self.volume.status(Volume::<Device>::ROOT).map_err(for_program)?;
        path.names().try_fold(root, |directory, name| {
            require_passage(user, &directory)?;
            self.volume.lookup(directory.node, name).map_err(for_program)
        })
    }

    /// The directory that a path leads to, if the user may use what lies in it.
    fn enter(&mut self, user: u32, path: Path) -> Result<Status, Error> {
        let directory = self.resolve(user, path)?;
        require_passage(user, &directory)?;
        Ok(directory)
    }

    /// As [`Self::enter`], for a change of the entries.
    fn enter_to_change(&mut self, user: u32, path: Path) -> Result<NodeId, Error> {
        let directory = self.enter(user, path)?;
        require(Access::Write, user, &directory)?;
        Ok(directory.node)
    }

    /// `None` if there is nothing with this name.
    fn find(&mut self, directory: NodeId, name: Name) -> Result<Option<Status>, VolumeError> {
        match self.volume.lookup(directory, name) {
            Ok(status) => Ok(Some(status)),
            Err(VolumeError::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn open(&mut self, user: u32, path: Path, flags: OpenFlags) -> Result<OpenFile, Error> {
        let Some((directory, name)) = path.split_last() else {
            let root = self.status(user, path)?;
            return self.open_existing(user, &root, flags);
        };
        let directory = self.enter(user, directory)?;
        if let Some(status) = self.find(directory.node, name).map_err(for_program)? {
            return self.open_existing(user, &status, flags);
        }
        if !flags.contains(OpenFlags::CREATE) {
            return Err(Error::NotFound);
        }
        require(Access::Write, user, &directory)?;
        let attributes = Attributes { owner: user, mode: Mode::NEW_FILE.bits() as u16 };
        let created = self.volume.create(directory.node, name, Kind::File, attributes);
        let node = created.map_err(for_program)?;
        Ok(OpenFile { node, kind: Kind::File, flags, position: 0 })
    }

    fn open_existing(
        &mut self,
        user: u32,
        status: &Status,
        flags: OpenFlags,
    ) -> Result<OpenFile, Error> {
        let Status { node, kind, .. } = *status;
        if flags.contains(OpenFlags::EXCLUSIVE) {
            return Err(Error::AlreadyExists);
        }
        if kind == Kind::Directory && flags != OpenFlags::READ {
            return Err(Error::IsDirectory);
        }
        let is_changed = flags.contains(OpenFlags::WRITE) || flags.contains(OpenFlags::TRUNCATE);
        for (is_wanted, access) in
            [(flags.contains(OpenFlags::READ), Access::Read), (is_changed, Access::Write)]
        {
            if is_wanted {
                require(access, user, status)?;
            }
        }
        if flags.contains(OpenFlags::WRITE) && self.volume.is_read_only() {
            return Err(Error::ReadOnly);
        }
        if flags.contains(OpenFlags::TRUNCATE) {
            self.drop_privilege(node)?;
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
        self.drop_privilege(file.node)?;
        let data = &self.transfer[..byte_length];
        let count = self.volume.write_at(file.node, start, data).map_err(for_program)?;
        Ok(start + count as u64)
    }

    /// Takes away [`Mode::RUNS_AS_OWNER`] before the contents change.
    fn drop_privilege(&mut self, node: NodeId) -> Result<(), Error> {
        let Status { attributes, .. } = self.status_of(node)?;
        if mode_of(attributes).contains(Mode::RUNS_AS_OWNER) {
            let mode = mode_of(attributes).without(Mode::RUNS_AS_OWNER);
            let attributes = Attributes { mode: mode.bits() as u16, ..attributes };
            self.volume.set_attributes(node, attributes).map_err(for_program)?;
        }
        Ok(())
    }

    /// As [`abi::Call::SetAccess`]. `None` leaves something as it is.
    pub fn set_access(
        &mut self,
        user: u32,
        path: Path,
        owner: Option<u32>,
        mode: Option<Mode>,
    ) -> Result<(), Error> {
        let Status { node, attributes, .. } = self.resolve(user, path)?;
        let needs_system =
            owner.is_some() || mode.is_some_and(|mode| mode.contains(Mode::RUNS_AS_OWNER));
        if user != SYSTEM_USER && (needs_system || user != attributes.owner) {
            return Err(Error::NotPermitted);
        }
        let old_mode = mode_of(attributes);
        let kept = if owner.is_some() { old_mode.without(Mode::RUNS_AS_OWNER) } else { old_mode };
        let changed = Attributes {
            owner: owner.unwrap_or(attributes.owner),
            mode: mode.unwrap_or(kept).bits() as u16,
        };
        self.volume.set_attributes(node, changed).map_err(for_program)
    }

    pub fn status(&mut self, user: u32, path: Path) -> Result<Status, Error> {
        self.resolve(user, path)
    }

    pub fn status_of(&mut self, node: NodeId) -> Result<Status, Error> {
        self.volume.status(node).map_err(for_program)
    }

    /// The next entry at the position of a directory, and the position behind it.
    pub fn read_directory(&mut self, directory: &OpenFile) -> Result<Option<(Entry, u64)>, Error> {
        self.volume.read_directory(directory.node, directory.position).map_err(for_program)
    }

    pub fn make_directory(&mut self, user: u32, path: Path) -> Result<(), Error> {
        let (directory, name) = path.split_last().ok_or(Error::AlreadyExists)?;
        let directory = self.enter(user, directory)?;
        if self.find(directory.node, name).map_err(for_program)?.is_some() {
            return Err(Error::AlreadyExists);
        }
        require(Access::Write, user, &directory)?;
        let attributes = Attributes { owner: user, mode: Mode::NEW_DIRECTORY.bits() as u16 };
        let created = self.volume.create(directory.node, name, Kind::Directory, attributes);
        created.map(drop).map_err(for_program)
    }

    pub fn remove(
        &mut self,
        user: u32,
        path: Path,
        is_open: impl Fn(NodeId) -> bool,
    ) -> Result<(), Error> {
        let (directory, name) = path.split_last().ok_or(Error::Busy)?;
        let directory = self.enter_to_change(user, directory)?;
        let target = self.volume.lookup(directory, name).map_err(for_program)?;
        if is_open(target.node) {
            return Err(Error::Busy);
        }
        self.volume.remove(directory, name).map_err(for_program)
    }

    /// What is moved may be open, because only its path changes.
    pub fn rename(
        &mut self,
        user: u32,
        old: Path,
        new: Path,
        is_open: impl Fn(NodeId) -> bool,
    ) -> Result<(), Error> {
        let (old_directory, old_name) = old.split_last().ok_or(Error::Busy)?;
        let old_directory = self.enter_to_change(user, old_directory)?;
        let source = self.volume.lookup(old_directory, old_name).map_err(for_program)?;
        let (new_directory, new_name) = new.split_last().ok_or(Error::AlreadyExists)?;
        let new_directory = self.enter_to_change(user, new_directory)?;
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
        user: u32,
        path: Path,
        most_bytes: usize,
        allocate: impl FnOnce(usize) -> Option<Vec<u8>>,
    ) -> Result<Program, Error> {
        let status = self.status(user, path)?;
        let Status { node, kind, size, attributes } = status;
        if kind == Kind::Directory {
            return Err(Error::IsDirectory);
        }
        require(Access::Run, user, &status)?;
        let byte_length = usize::try_from(size).ok().filter(|size| *size <= most_bytes);
        let mut contents =
            allocate(byte_length.ok_or(Error::BadExecutable)?).ok_or(Error::OutOfMemory)?;
        let count = self.volume.read_at(node, 0, &mut contents).map_err(for_program)?;
        contents.truncate(count);
        let runs_as_owner = mode_of(attributes).contains(Mode::RUNS_AS_OWNER);
        if runs_as_owner && attributes.owner > LAST_USER {
            return Err(Error::Corrupted);
        }
        Ok(Program { contents, runs_as: runs_as_owner.then_some(attributes.owner) })
    }
}

/// The file of a program.
#[derive(Debug, PartialEq, Eq)]
pub struct Program {
    pub contents: Vec<u8>,
    /// The owner, if [`Mode::RUNS_AS_OWNER`] is set.
    pub runs_as: Option<u32>,
}

/// The volume refuses a mode with unknown bits when it reads or writes it.
pub fn mode_of(attributes: Attributes) -> Mode {
    Mode::from_bits(attributes.mode.into()).expect("the volume checks each mode")
}

fn require(access: Access, user: u32, status: &Status) -> Result<(), Error> {
    let Attributes { owner, .. } = status.attributes;
    if access.is_allowed(user, owner, mode_of(status.attributes)) {
        Ok(())
    } else {
        Err(Error::NotPermitted)
    }
}

/// For a directory on the way to something. Whatever else is there gives another error later.
fn require_passage(user: u32, directory: &Status) -> Result<(), Error> {
    match directory.kind {
        Kind::Directory => require(Access::Run, user, directory),
        Kind::File => Err(Error::NotDirectory),
    }
}

#[cfg(test)]
mod tests;
