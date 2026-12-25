//! Access to device registers in memory.

/// Registers named by their byte offset, which must be a multiple of their size. An access outside
/// the range panics, so an offset that comes from the device must be checked with
/// [`Registers::contains`] first.
///
/// A device that is gone reads as all ones.
pub trait Registers: Send + Sync {
    fn byte_length(&self) -> u64;

    fn read_u8(&self, offset: u64) -> u8;
    fn read_u16(&self, offset: u64) -> u16;
    fn read_u32(&self, offset: u64) -> u32;
    fn write_u8(&self, offset: u64, value: u8);
    fn write_u16(&self, offset: u64, value: u16);
    fn write_u32(&self, offset: u64, value: u32);

    /// Reads the lower half first. Not every device takes an access of eight bytes.
    fn read_u64(&self, offset: u64) -> u64 {
        let low = self.read_u32(offset);
        u64::from(self.read_u32(offset + 4)) << u32::BITS | u64::from(low)
    }

    /// Writes the lower half first.
    fn write_u64(&self, offset: u64, value: u64) {
        self.write_u32(offset, value as u32);
        self.write_u32(offset + 4, (value >> u32::BITS) as u32);
    }

    /// True if `byte_length` bytes at `offset` are all registers of this device.
    fn contains(&self, offset: u64, byte_length: u64) -> bool {
        offset.checked_add(byte_length).is_some_and(|end| end <= self.byte_length())
    }
}

#[cfg(target_os = "none")]
pub use mapped::MappedRegisters;

#[cfg(target_os = "none")]
mod mapped {
    use super::Registers;
    use crate::memory::{self, MemoryError};
    use core::ptr::with_exposed_provenance_mut;

    /// Registers in the kernel's address space, mapped for good.
    #[derive(Debug)]
    pub struct MappedRegisters {
        base: *mut u8,
        byte_length: u64,
    }

    // SAFETY: the pointer is only used for volatile accesses to device memory, which every thread
    // may make.
    unsafe impl Send for MappedRegisters {}
    // SAFETY: as above. Accesses of a register's size are never torn.
    unsafe impl Sync for MappedRegisters {}

    impl MappedRegisters {
        /// # Safety
        /// The range must belong to a device that the caller drives alone. What is written there
        /// must not make the device access memory that the kernel uses for something else.
        pub unsafe fn map(physical: u64, byte_length: u64) -> Result<Self, MemoryError> {
            let address = memory::map_device(physical, byte_length)?;
            Ok(Self { base: with_exposed_provenance_mut(address as usize), byte_length })
        }

        #[track_caller]
        fn register<T>(&self, offset: u64) -> *mut T {
            let size = size_of::<T>() as u64;
            assert!(
                offset.is_multiple_of(size) && self.contains(offset, size),
                "no {size}-byte register at offset {offset:#x} of {:#x}",
                self.byte_length
            );
            self.base.wrapping_add(offset as usize).cast()
        }
    }

    macro_rules! access {
        ($read:ident, $write:ident, $type:ty) => {
            #[track_caller]
            fn $read(&self, offset: u64) -> $type {
                // SAFETY: `register` checked that the register is mapped and aligned, as every BAR
                // starts at a multiple of 16 bytes.
                unsafe { self.register::<$type>(offset).read_volatile() }
            }

            #[track_caller]
            fn $write(&self, offset: u64, value: $type) {
                // SAFETY: as for reading. The caller of `map` vouches for the effects.
                unsafe { self.register::<$type>(offset).write_volatile(value) }
            }
        };
    }

    impl Registers for MappedRegisters {
        fn byte_length(&self) -> u64 {
            self.byte_length
        }

        access!(read_u8, write_u8, u8);
        access!(read_u16, write_u16, u16);
        access!(read_u32, write_u32, u32);
    }
}

/// Registers for unit tests that read back what was written.
#[cfg(test)]
pub mod fake {
    use super::Registers;
    use std::sync::Mutex;

    pub struct FakeRegisters(Mutex<Vec<u8>>);

    impl FakeRegisters {
        pub fn new(byte_length: usize) -> Self {
            Self(Mutex::new(vec![0; byte_length]))
        }

        fn read<const SIZE: usize>(&self, offset: u64) -> [u8; SIZE] {
            assert!(offset.is_multiple_of(SIZE as u64), "{offset:#x} is not aligned");
            self.0.lock().unwrap()[offset as usize..][..SIZE].try_into().unwrap()
        }

        fn write<const SIZE: usize>(&self, offset: u64, bytes: [u8; SIZE]) {
            assert!(offset.is_multiple_of(SIZE as u64), "{offset:#x} is not aligned");
            self.0.lock().unwrap()[offset as usize..][..SIZE].copy_from_slice(&bytes);
        }
    }

    impl Registers for FakeRegisters {
        fn byte_length(&self) -> u64 {
            self.0.lock().unwrap().len() as u64
        }

        fn read_u8(&self, offset: u64) -> u8 {
            u8::from_le_bytes(self.read(offset))
        }

        fn read_u16(&self, offset: u64) -> u16 {
            u16::from_le_bytes(self.read(offset))
        }

        fn read_u32(&self, offset: u64) -> u32 {
            u32::from_le_bytes(self.read(offset))
        }

        fn write_u8(&self, offset: u64, value: u8) {
            self.write(offset, value.to_le_bytes());
        }

        fn write_u16(&self, offset: u64, value: u16) {
            self.write(offset, value.to_le_bytes());
        }

        fn write_u32(&self, offset: u64, value: u32) {
            self.write(offset, value.to_le_bytes());
        }
    }
}
