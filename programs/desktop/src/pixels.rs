//! Shared memory as a picture.

use abi::Error;
use core::sync::atomic::AtomicU32;
use graphics::Canvas;
use user::shared_memory::{MapAccess, Mapping, SharedMemory};

const PIXEL_BYTES: u64 = 4;

/// Rows of pixels without gaps.
pub struct Pixels {
    memory: SharedMemory,
    mapping: Mapping,
    size: (i32, i32),
}

impl Pixels {
    pub fn new(size: (i32, i32)) -> Result<Self, Error> {
        let count = u64::from(size.0.unsigned_abs()) * u64::from(size.1.unsigned_abs());
        let memory = SharedMemory::new(count * PIXEL_BYTES)?;
        let mapping = memory.map(MapAccess::ReadWrite)?;
        Ok(Self { memory, mapping, size })
    }

    /// The pixels of another program, which can only be read. Nothing may be drawn into them.
    pub fn of_program(memory: SharedMemory, size: (i32, i32)) -> Result<Self, Error> {
        let mapping = memory.map(MapAccess::ReadOnly)?;
        Ok(Self { memory, mapping, size })
    }

    pub fn memory(&self) -> &SharedMemory {
        &self.memory
    }

    pub fn size(&self) -> (i32, i32) {
        self.size
    }

    /// `None` if the memory is too small for the size.
    pub fn canvas(&self) -> Option<Canvas<'_>> {
        let words = self.mapping.byte_length() / size_of::<AtomicU32>();
        // SAFETY: the mapping has this many words, aligned to pages, and stays as long as the result.
        // Whoever else changes them only makes atomic accesses give other values.
        let pixels = unsafe {
            core::slice::from_raw_parts(self.mapping.start().as_ptr().cast::<AtomicU32>(), words)
        };
        Canvas::new(pixels, self.size.0, self.size.1, usize::try_from(self.size.0).ok()?)
    }
}
