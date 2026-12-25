//! The root filesystem: paths, open files, and the mounted MarrowFS volume.
//!
//! Nothing here knows processes. The table of open files is part of each process, and whoever
//! removes something says how to find out whether it is open.

pub mod error;
pub mod filesystem;
pub mod open_files;
pub mod partition;
pub mod path;

#[cfg(target_os = "none")]
mod root;
#[cfg(target_os = "none")]
pub use root::{has_root, mount_root, with_root};

#[cfg(test)]
pub mod test_disk;
