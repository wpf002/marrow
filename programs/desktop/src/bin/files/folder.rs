//! The contents of a folder.

use abi::{Error, FileKind};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use user::filesystem::{names_in, status};
use user::path::join;

pub struct Item {
    pub name: String,
    pub is_folder: bool,
    pub size: u64,
}

impl Item {
    pub const fn kind(&self) -> &'static str {
        if self.is_folder { "Folder" } else { "File" }
    }

    /// Rounded up, so that nothing with contents looks empty.
    pub fn size_text(&self) -> String {
        const KIB: u64 = 1024;
        const MIB: u64 = 1024 * KIB;
        match self.size {
            _ if self.is_folder => String::new(),
            0..KIB => format!("{} B", self.size),
            KIB..MIB => format!("{} KiB", self.size.div_ceil(KIB)),
            _ => format!("{} MiB", self.size.div_ceil(MIB)),
        }
    }
}

/// Folders first, each in the order of their names.
pub fn read(path: &str) -> Result<Vec<Item>, Error> {
    let mut items = Vec::new();
    for name in names_in(path)? {
        match status(&join(path, &name)) {
            Ok(status) => {
                let is_folder = status.kind == FileKind::Directory;
                items.push(Item { name, is_folder, size: status.size });
            }
            // Somebody removed it since.
            Err(Error::NotFound) => {}
            Err(error) => return Err(error),
        }
    }
    items.sort_by_key(|item| !item.is_folder);
    Ok(items)
}
