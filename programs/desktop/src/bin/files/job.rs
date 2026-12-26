//! Copying and deleting in small steps, so that the window can be used meanwhile.

use abi::{Error, FileKind, OpenFlags};
use alloc::string::String;
use alloc::vec::Vec;
use user::files::File;
use user::filesystem::{make_directory, names_in, open, open_to_read, remove, status};
use user::path::join;

/// Bytes that are copied in one step.
const STEP_BYTES: usize = 64 * 1024;

pub enum Job {
    Copy {
        /// What is left, as source and target. The next one is the last.
        left: Vec<(String, String)>,
        open: Option<(File, File)>,
        target: String,
    },
    /// What is left. The next one is the last.
    Delete { left: Vec<String> },
}

impl Job {
    pub fn copy(source: &str, target: &str) -> Self {
        let left = Vec::from([(source.into(), target.into())]);
        Self::Copy { left, open: None, target: target.into() }
    }

    pub fn delete(path: &str) -> Self {
        Self::Delete { left: Vec::from([path.into()]) }
    }

    /// What removes the traces of a job that isn't finished.
    pub fn clean_up(self) -> Option<Self> {
        match self {
            Self::Copy { target, .. } if status(&target).is_ok() => Some(Self::delete(&target)),
            _ => None,
        }
    }

    /// Does the next part. Returns whether everything is done.
    pub fn step(&mut self) -> Result<bool, Error> {
        match self {
            Self::Copy { left, open, .. } => copy_step(left, open),
            Self::Delete { left } => delete_step(left),
        }
    }
}

fn copy_step(
    left: &mut Vec<(String, String)>,
    files: &mut Option<(File, File)>,
) -> Result<bool, Error> {
    if let Some((from, to)) = files {
        let mut buffer = alloc::vec![0; STEP_BYTES];
        match from.read(&mut buffer)? {
            0 => *files = None,
            count => to.write_all(&buffer[..count])?,
        }
        return Ok(false);
    }
    let Some((source, target)) = left.pop() else {
        return Ok(true);
    };
    if status(&source)?.kind == FileKind::Directory {
        make_directory(&target)?;
        let names = names_in(&source)?;
        left.extend(names.iter().map(|name| (join(&source, name), join(&target, name))));
    } else {
        let from = open_to_read(&source)?;
        // The folder is new, so nothing can be there already.
        let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE;
        *files = Some((from, open(&target, flags)?));
    }
    Ok(false)
}

/// A folder comes back after its contents, and is empty then.
fn delete_step(left: &mut Vec<String>) -> Result<bool, Error> {
    let Some(path) = left.last() else {
        return Ok(true);
    };
    if status(path)?.kind == FileKind::Directory {
        let names = names_in(path)?;
        if !names.is_empty() {
            let contents: Vec<String> = names.iter().map(|name| join(path, name)).collect();
            left.extend(contents);
            return Ok(false);
        }
    }
    remove(path)?;
    left.pop();
    Ok(left.is_empty())
}
