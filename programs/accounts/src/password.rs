//! Passwords in memory, and their hashes.

use abi::Error;
use accounts::{COST, SALT_BYTES, Secret};
use argon2::{Block, Cost};
use core::hint::black_box;
use user::shared_memory::{MapAccess, Mapping, SharedMemory};
use user::system::random;

/// Bytes that are cleared when they aren't needed any more.
pub struct Hidden<const LENGTH: usize> {
    bytes: [u8; LENGTH],
    length: usize,
}

impl<const LENGTH: usize> Hidden<LENGTH> {
    /// `fill` gets all of the memory and returns how much of it counts.
    pub fn fill_with(fill: impl FnOnce(&mut [u8]) -> Result<usize, Error>) -> Result<Self, Error> {
        let mut hidden = Self { bytes: [0; LENGTH], length: 0 };
        hidden.length = fill(&mut hidden.bytes)?.min(LENGTH);
        Ok(hidden)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
}

impl<const LENGTH: usize> Drop for Hidden<LENGTH> {
    fn drop(&mut self) {
        self.bytes.fill(0);
        // Without this the compiler may leave out a write that nobody reads.
        black_box(&self.bytes);
    }
}

/// What Argon2id works in. It is too large for the memory that a process can map for itself.
struct Workspace {
    mapping: Mapping,
    blocks: usize,
}

impl Workspace {
    fn new(cost: Cost) -> Result<Self, Error> {
        let blocks = cost.memory as usize;
        let memory = SharedMemory::new((blocks * size_of::<Block>()) as u64)?;
        Ok(Self { mapping: memory.map(MapAccess::ReadWrite)?, blocks })
    }

    fn blocks(&mut self) -> &mut [Block] {
        let start = self.mapping.start().cast::<Block>();
        // SAFETY: the mapping has this many blocks, starts at a page and lives as long as the
        // result. Its object was never given to another process, and only this one mapping of it
        // exists, which is borrowed for this alone. Every value of the bytes is a block.
        unsafe { core::slice::from_raw_parts_mut(start.as_ptr(), self.blocks) }
    }
}

/// Hashes a new password with a new salt.
pub fn hash(password: &[u8]) -> Result<Secret, Error> {
    let mut salt = [0; SALT_BYTES];
    random(&mut salt)?;
    let mut workspace = Workspace::new(COST)?;
    Secret::new(password, salt, COST, workspace.blocks()).ok_or(Error::InvalidArgument)
}

/// Whether the password is that of the secret. Without one it takes as long and is false.
pub fn matches(password: &[u8], secret: Option<&Secret>) -> Result<bool, Error> {
    let Some(secret) = secret else {
        hash(password)?;
        return Ok(false);
    };
    let mut workspace = Workspace::new(secret.cost)?;
    secret.matches(password, workspace.blocks()).ok_or(Error::InvalidArgument)
}
