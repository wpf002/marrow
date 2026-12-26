//! Files and directories as the kernel offers them. Paths are absolute.

use crate::system::call;
use abi::{
    Call, Error, FileKind, Mode, OpenFlags, Origin, RawDirectoryEntry, RawFileStatus, SAME_MODE,
    SAME_USER,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub kind: FileKind,
    /// In bytes. Says nothing for a directory.
    pub size: u64,
    /// Two paths with the same number lead to the same file.
    pub node: u64,
    /// Zero, as `mode`, for what lies in no directory.
    pub owner: u32,
    pub mode: Mode,
}

impl From<RawFileStatus> for Status {
    fn from(raw: RawFileStatus) -> Self {
        let kind = u32::try_from(raw.kind).ok().and_then(FileKind::from_number);
        let kind = kind.expect("the kernel writes only known kinds");
        let mode = Mode::from_bits(raw.mode).expect("the kernel writes only known modes");
        Self { kind, size: raw.size, node: raw.node, owner: raw.owner, mode }
    }
}

/// Where a file is read or written next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Position {
    Start(u64),
    Current(i64),
    End(i64),
}

/// An open file or directory. Dropping it closes it.
#[derive(Debug, PartialEq, Eq)]
pub struct File {
    descriptor: u64,
}

impl File {
    pub fn open(path: &str, flags: OpenFlags) -> Result<Self, Error> {
        let arguments = [path.as_ptr() as u64, path.len() as u64, flags.bits()];
        // SAFETY: the kernel only reads the path.
        let descriptor = unsafe { call(Call::Open, arguments) }?;
        Ok(Self { descriptor })
    }

    /// Takes over an open descriptor.
    pub fn from_descriptor(descriptor: u32) -> Self {
        Self { descriptor: descriptor.into() }
    }

    /// Opens an existing file for reading.
    pub fn open_to_read(path: &str) -> Result<Self, Error> {
        Self::open(path, OpenFlags::READ)
    }

    /// Opens an empty file for writing. What the path led to before is lost.
    pub fn create(path: &str) -> Result<Self, Error> {
        Self::open(path, OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE)
    }

    /// The number that the kernel knows it by.
    pub fn descriptor(&self) -> u64 {
        self.descriptor
    }

    /// Returns the number of bytes read, which is 0 only at the end of the file or for an empty
    /// buffer.
    pub fn read(&self, buffer: &mut [u8]) -> Result<usize, Error> {
        let arguments = [self.descriptor, buffer.as_mut_ptr() as u64, buffer.len() as u64];
        // SAFETY: the kernel writes only to the buffer, which is borrowed for this alone.
        unsafe { call(Call::Read, arguments) }.map(|count| count as usize)
    }

    /// Reads until the buffer is full or the file ends, and returns the number of bytes.
    pub fn read_all(&self, buffer: &mut [u8]) -> Result<usize, Error> {
        let mut filled = 0;
        while filled < buffer.len() {
            match self.read(&mut buffer[filled..])? {
                0 => break,
                count => filled += count,
            }
        }
        Ok(filled)
    }

    /// Returns the number of bytes written, which can be fewer than there are.
    pub fn write(&self, data: &[u8]) -> Result<usize, Error> {
        let arguments = [self.descriptor, data.as_ptr() as u64, data.len() as u64];
        // SAFETY: the kernel only reads the data.
        unsafe { call(Call::Write, arguments) }.map(|count| count as usize)
    }

    /// After an error, any part of the data may have been written.
    pub fn write_all(&self, mut data: &[u8]) -> Result<(), Error> {
        while !data.is_empty() {
            let count = self.write(data)?;
            data = &data[count..];
        }
        Ok(())
    }

    /// Returns the new position from the start.
    pub fn seek(&self, position: Position) -> Result<u64, Error> {
        let (offset, origin) = match position {
            Position::Start(offset) => {
                (i64::try_from(offset).map_err(|_| Error::InvalidArgument)?, Origin::Start)
            }
            Position::Current(offset) => (offset, Origin::Current),
            Position::End(offset) => (offset, Origin::End),
        };
        // SAFETY: the call uses no memory.
        unsafe { call(Call::Seek, [self.descriptor, offset as u64, origin as u64]) }
    }

    pub fn status(&self) -> Result<Status, Error> {
        let mut raw = RawFileStatus::default();
        // SAFETY: the kernel writes only to `raw`, which is borrowed for this alone.
        unsafe { call(Call::StatusOfOpen, [self.descriptor, &raw mut raw as u64]) }?;
        Ok(raw.into())
    }
}

impl Drop for File {
    fn drop(&mut self) {
        // SAFETY: the call uses no memory.
        let result = unsafe { call(Call::Close, [self.descriptor]) };
        result.expect("the descriptor is open as long as its owner exists");
    }
}

/// An open directory.
#[derive(Debug, PartialEq, Eq)]
pub struct Directory(File);

/// Something in a directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry(RawDirectoryEntry);

impl Entry {
    pub fn name(&self) -> &str {
        self.0.name().expect("the kernel writes only valid names")
    }

    pub fn kind(&self) -> FileKind {
        FileKind::from_number(self.0.kind).expect("the kernel writes only known kinds")
    }

    /// As in [`Status`].
    pub fn node(&self) -> u64 {
        self.0.node
    }
}

impl Directory {
    pub fn open(path: &str) -> Result<Self, Error> {
        let directory = File::open(path, OpenFlags::READ)?;
        match directory.status()?.kind {
            FileKind::Directory => Ok(Self(directory)),
            _ => Err(Error::NotDirectory),
        }
    }

    /// `None` after the last one.
    pub fn next_entry(&self) -> Result<Option<Entry>, Error> {
        let mut raw = RawDirectoryEntry::EMPTY;
        let arguments = [self.0.descriptor, &raw mut raw as u64];
        // SAFETY: the kernel writes only to `raw`, which is borrowed for this alone.
        let count = unsafe { call(Call::ReadDirectory, arguments) }?;
        Ok((count > 0).then_some(Entry(raw)))
    }

    /// Lets [`Self::next_entry`] start again.
    pub fn rewind(&self) -> Result<(), Error> {
        self.0.seek(Position::Start(0)).map(drop)
    }
}

/// Changes the owner, the mode or both.
pub fn set_access(path: &str, owner: Option<u32>, mode: Option<Mode>) -> Result<(), Error> {
    let owner = owner.unwrap_or(SAME_USER);
    let mode = mode.map_or(SAME_MODE, Mode::bits);
    let arguments = [path.as_ptr() as u64, path.len() as u64, owner.into(), mode.into()];
    // SAFETY: the kernel only reads the path.
    unsafe { call(Call::SetAccess, arguments) }.map(drop)
}

pub fn status(path: &str) -> Result<Status, Error> {
    let mut raw = RawFileStatus::default();
    let arguments = [path.as_ptr() as u64, path.len() as u64, &raw mut raw as u64];
    // SAFETY: the kernel reads the path and writes only to `raw`, which is borrowed for this alone.
    unsafe { call(Call::Status, arguments) }?;
    Ok(raw.into())
}

pub fn make_directory(path: &str) -> Result<(), Error> {
    // SAFETY: the kernel only reads the path.
    unsafe { call(Call::MakeDirectory, [path.as_ptr() as u64, path.len() as u64]) }.map(drop)
}

/// Removes a file or an empty directory that nobody has open.
pub fn remove(path: &str) -> Result<(), Error> {
    // SAFETY: the kernel only reads the path.
    unsafe { call(Call::Remove, [path.as_ptr() as u64, path.len() as u64]) }.map(drop)
}

/// Moves a file or directory. A file replaces a file that nobody has open.
pub fn rename(old: &str, new: &str) -> Result<(), Error> {
    let arguments = [old.as_ptr() as u64, old.len() as u64, new.as_ptr() as u64, new.len() as u64];
    // SAFETY: the kernel only reads the paths.
    unsafe { call(Call::Rename, arguments) }.map(drop)
}

/// Returns once all changes so far would survive a loss of power.
pub fn sync() -> Result<(), Error> {
    // SAFETY: the call uses no memory.
    unsafe { call(Call::Sync, []) }.map(drop)
}
