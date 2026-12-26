//! Memory that several programs can have at the same time.

use crate::files::File;
use crate::system::call;
use abi::{Call, Error};
use core::ptr::{NonNull, with_exposed_provenance_mut};

/// What a program can do with a mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapAccess {
    ReadOnly,
    ReadWrite,
}

/// An object of shared memory. Dropping it closes the descriptor, but mappings stay.
#[derive(Debug)]
pub struct SharedMemory(File);

impl SharedMemory {
    /// Makes an object full of zeros, rounded up to whole pages.
    pub fn new(byte_length: u64) -> Result<Self, Error> {
        // SAFETY: the call touches no memory of the program.
        let descriptor = unsafe { call(Call::CreateSharedMemory, [byte_length]) }?;
        Ok(Self::from_descriptor(descriptor as u32))
    }

    pub(crate) fn from_descriptor(descriptor: u32) -> Self {
        Self(File::from_descriptor(descriptor))
    }

    pub fn descriptor(&self) -> u32 {
        self.0.descriptor() as u32
    }

    /// In bytes, always whole pages.
    pub fn size(&self) -> Result<u64, Error> {
        Ok(self.0.status()?.size)
    }

    pub fn map(&self, access: MapAccess) -> Result<Mapping, Error> {
        let byte_length = self.size()? as usize;
        let is_writable = access == MapAccess::ReadWrite;
        // SAFETY: the kernel only adds memory where the program had none.
        let address =
            unsafe { call(Call::MapSharedMemory, [self.descriptor().into(), is_writable.into()]) }?;
        let start = NonNull::new(with_exposed_provenance_mut(address as usize))
            .expect("the kernel maps nothing at zero");
        Ok(Mapping { start, byte_length, access })
    }
}

/// Shared memory that this program has mapped, until it is dropped.
///
/// Others can change the memory at any time, so there are no references into it, only volatile
/// accesses to whole words.
#[derive(Debug)]
pub struct Mapping {
    start: NonNull<u32>,
    byte_length: usize,
    access: MapAccess,
}

impl Mapping {
    pub fn start(&self) -> NonNull<u32> {
        self.start
    }

    pub fn byte_length(&self) -> usize {
        self.byte_length
    }

    fn word_count(&self) -> usize {
        self.byte_length / size_of::<u32>()
    }

    /// Panics if the mapping has no such word.
    pub fn read(&self, index: usize) -> u32 {
        assert!(index < self.word_count(), "word {index} is outside of the mapping");
        // SAFETY: the word lies in the mapping, which stays until `self` is dropped. Every value is a
        // valid `u32`.
        unsafe { self.start.add(index).read_volatile() }
    }

    /// Panics if the mapping has no such word or is only for reading.
    pub fn write(&self, index: usize, word: u32) {
        assert!(index < self.word_count(), "word {index} is outside of the mapping");
        assert!(self.access == MapAccess::ReadWrite, "the mapping is only for reading");
        // SAFETY: as in `read`, and the program can write there. Nobody has a reference to it.
        unsafe { self.start.add(index).write_volatile(word) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: nothing borrows from the mapping, and nobody uses its pointer any more.
        let result = unsafe { call(Call::UnmapSharedMemory, [self.start.addr().get() as u64]) };
        result.expect("the memory was mapped there");
    }
}
