//! Writes a protective MBR, a GPT and a FAT32 volume to a block device.
//!
//! The crate never allocates and never reads the device. Identifiers are parameters, so the same
//! inputs always give the same bytes.
#![cfg_attr(not(test), no_std)]

mod crc32;
mod error;
pub mod fat32;
pub mod gpt;
mod name;
#[cfg(test)]
mod test_device;

pub use error::{Error, FormatError, LayoutError, NameError};
pub use name::{ShortName, VolumeLabel};

/// The only sector size supported. Disks with 4096-byte logical sectors are not.
pub const BLOCK_SIZE: usize = 512;

pub(crate) type Block = [u8; BLOCK_SIZE];

pub trait BlockDevice {
    type Error;

    fn block_count(&self) -> u64;

    /// Writes consecutive blocks. `data` is always a non-empty whole number of blocks and the range
    /// always lies inside `block_count`.
    fn write_blocks(&mut self, first_block: u64, data: &[u8]) -> Result<(), Self::Error>;
}

/// Copies `bytes` into `block` at `offset`.
pub(crate) fn put(block: &mut Block, offset: usize, bytes: &[u8]) {
    block[offset..offset + bytes.len()].copy_from_slice(bytes);
}
