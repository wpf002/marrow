//! Files and directories by the paths that people write, which can be relative.
//!
//! [`crate::files`] has the same calls exactly as the kernel offers them.

use crate::files::{self, Directory, File, Status};
use crate::path;
use crate::single::Single;
use abi::{Error, FileKind, OpenFlags};
use alloc::string::String;
use alloc::vec::Vec;

/// Empty until the runtime has read the argument block.
static CURRENT_DIRECTORY: Single<String> = Single::new(String::new());

pub(crate) fn start_in(directory: &str) {
    CURRENT_DIRECTORY.with(|current| {
        current.clear();
        current.push_str(directory);
    });
}

pub fn current_directory() -> String {
    CURRENT_DIRECTORY.with(|current| current.clone())
}

pub fn set_current_directory(path: &str) -> Result<(), Error> {
    let directory = resolve(path)?;
    if files::status(&directory)?.kind != FileKind::Directory {
        return Err(Error::NotDirectory);
    }
    CURRENT_DIRECTORY.with(|current| *current = directory);
    Ok(())
}

/// The absolute path without `.` and `..`.
pub fn resolve(path: &str) -> Result<String, Error> {
    // An empty path names nothing.
    CURRENT_DIRECTORY.with(|current| path::resolve(current, path)).ok_or(Error::NotFound)
}

pub fn open(path: &str, flags: OpenFlags) -> Result<File, Error> {
    File::open(&resolve(path)?, flags)
}

/// Opens a file to read it. A directory is refused here, not at the first read.
pub fn open_to_read(path: &str) -> Result<File, Error> {
    let file = open(path, OpenFlags::READ)?;
    if file.status()?.kind == FileKind::Directory { Err(Error::IsDirectory) } else { Ok(file) }
}

pub fn status(path: &str) -> Result<Status, Error> {
    files::status(&resolve(path)?)
}

/// The names in a directory in the order of their bytes.
pub fn names_in(path: &str) -> Result<Vec<String>, Error> {
    let directory = Directory::open(&resolve(path)?)?;
    let mut names: Vec<String> = Vec::new();
    while let Some(entry) = directory.next_entry()? {
        names.try_reserve(1).map_err(|_| Error::OutOfMemory)?;
        names.push(entry.name().into());
    }
    names.sort_unstable();
    Ok(names)
}

pub fn make_directory(path: &str) -> Result<(), Error> {
    files::make_directory(&resolve(path)?)
}

pub fn remove(path: &str) -> Result<(), Error> {
    files::remove(&resolve(path)?)
}

pub fn rename(old: &str, new: &str) -> Result<(), Error> {
    files::rename(&resolve(old)?, &resolve(new)?)
}
