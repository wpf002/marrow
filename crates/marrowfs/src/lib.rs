//! MarrowFS, a copy-on-write filesystem. `docs/ARCHITECTURE.md` describes the format and the order
//! of writes that keeps a volume consistent.
//!
//! Everything read from the device is untrusted. Damage gives an error and never a panic, a loop
//! without an end or wrong data.
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

mod cache;
mod error;
mod initialize;
mod layout;
mod memory;
mod name;
mod space;
mod volume;

pub use error::{Error, NameError};
pub use initialize::format;
pub use name::{Entry, Name};
pub use volume::{Options, Status, Summary, Volume};

pub const BLOCK_SIZE: usize = 4096;
/// The longest name of a file or directory.
pub const NAME_BYTES: usize = 112;
/// The most bytes that one `write_at` takes.
pub const WRITE_BYTES: usize = 64 * 1024;

/// Blocks of `BLOCK_SIZE`, numbered from the start of the volume. The volume checks every range
/// before it uses it.
pub trait BlockDevice {
    type Error: Copy + core::fmt::Debug + core::fmt::Display;

    fn block_count(&self) -> u64;

    /// `buffer` is a whole number of blocks, at least one.
    fn read(&mut self, first_block: u64, buffer: &mut [u8]) -> Result<(), Self::Error>;

    /// `data` is a whole number of blocks, at least one.
    fn write(&mut self, first_block: u64, data: &[u8]) -> Result<(), Self::Error>;

    /// Returns once everything written so far would survive a loss of power.
    fn flush(&mut self) -> Result<(), Self::Error>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VolumeId(pub [u8; 16]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Directory,
}

/// Whom a file or directory belongs to, and what who may do with it. The volume only keeps this.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attributes {
    pub owner: u32,
    /// Bits of [`Self::MODE_BITS`].
    pub mode: u16,
}

impl Attributes {
    /// Read, write and run for the owner and for others, and that a program runs as its owner.
    pub const MODE_BITS: u16 = 0o4707;
    /// Those of everything on a volume of the first version: user 0 can do all, and others can read
    /// and run.
    pub const DEFAULT: Self = Self { owner: 0, mode: 0o705 };
}

/// The number of an inode. That of a removed file or directory may be used again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub(crate) u64);

impl NodeId {
    pub const fn number(self) -> u64 {
        self.0
    }
}
