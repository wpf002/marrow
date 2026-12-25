//! Protective MBR and GUID partition table.

mod format;
mod read;
mod write;

pub use format::{ALIGNMENT_BLOCKS, BACKUP_BLOCKS, FIRST_USABLE_BLOCK, Guid};
pub use read::{FoundPartition, ReadError, ReadSectors, find_partition};
pub use write::{Partition, write};
