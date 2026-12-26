//! Buffers that a program names in a system call. Nothing else in the kernel uses user addresses.

use abi::layout::{USER_END, USER_START};
use core::ops::Range;

/// `None` if the bytes wouldn't all lie in the user part of the address space.
pub fn user_range(address: u64, byte_length: u64) -> Option<Range<u64>> {
    let end = address.checked_add(byte_length)?;
    (address >= USER_START && end <= USER_END).then_some(address..end)
}

#[cfg(target_os = "none")]
pub use kernel_access::*;

#[cfg(target_os = "none")]
mod kernel_access {
    use super::super::user_space::UserTables;
    use super::user_range;
    use crate::arch::{self, mmu};
    use abi::Error;
    use abi::layout::PAGE_SIZE;
    use core::ops::Range;

    enum Access {
        Read,
        Write,
    }

    /// Memory of the running program that was mapped with the needed permission when this was made.
    /// If that has changed since, a copy fails. An empty buffer may have any address.
    pub struct UserBuffer {
        address: u64,
        byte_length: usize,
    }

    impl UserBuffer {
        pub fn readable(address: u64, byte_length: usize) -> Result<Self, Error> {
            Self::checked(address, byte_length, Access::Read)
        }

        pub fn writable(address: u64, byte_length: usize) -> Result<Self, Error> {
            Self::checked(address, byte_length, Access::Write)
        }

        fn checked(address: u64, byte_length: usize, access: Access) -> Result<Self, Error> {
            if byte_length > 0 {
                let range = user_range(address, byte_length as u64).ok_or(Error::BadAddress)?;
                if !allows(range, access) {
                    return Err(Error::BadAddress);
                }
            }
            Ok(Self { address, byte_length })
        }

        pub fn len(&self) -> usize {
            self.byte_length
        }

        pub fn is_empty(&self) -> bool {
            self.byte_length == 0
        }

        /// The first `byte_length` bytes, which must lie in the buffer.
        pub fn start(&self, byte_length: usize) -> Self {
            self.part(0, byte_length)
        }

        /// `byte_length` bytes from `offset` on, which must lie in the buffer.
        pub fn part(&self, offset: usize, byte_length: usize) -> Self {
            let is_inside = offset <= self.byte_length && byte_length <= self.byte_length - offset;
            assert!(is_inside, "the buffer is shorter");
            // Can't overflow, since a buffer that isn't empty lies in user memory.
            Self { address: self.address.wrapping_add(offset as u64), byte_length }
        }

        /// Fills `destination`, which must be as long as the buffer. After an error, any part of it
        /// may have changed.
        pub fn read(&self, destination: &mut [u8]) -> Result<(), Error> {
            assert!(destination.len() == self.byte_length, "the lengths differ");
            let kernel_address = destination.as_mut_ptr().expose_provenance() as u64;
            self.copy(kernel_address, self.address)
        }

        /// Fills the buffer from `source`, which must be as long.
        pub fn write(&self, source: &[u8]) -> Result<(), Error> {
            assert!(source.len() == self.byte_length, "the lengths differ");
            self.copy(self.address, source.as_ptr().expose_provenance() as u64)
        }

        /// One of the addresses must be that of this buffer.
        fn copy(&self, destination: u64, source: u64) -> Result<(), Error> {
            if self.byte_length == 0 {
                return Ok(());
            }
            // SAFETY: `checked` made sure that the user range lies in the lower half. The kernel
            // range is a slice that `read` or `write` borrows meanwhile, mutably if it is written.
            let is_complete =
                unsafe { arch::copy_user_bytes(destination, source, self.byte_length as u64) };
            if is_complete { Ok(()) } else { Err(Error::BadAddress) }
        }
    }

    /// Checks every page of `range` in the page tables in use.
    fn allows(range: Range<u64>, access: Access) -> bool {
        let root = mmu::page_table_root();
        let first_page = range.start - range.start % PAGE_SIZE;
        (first_page..range.end).step_by(PAGE_SIZE as usize).all(|page| {
            // SAFETY: the root in use is that of the kernel or of the running process. Both have
            // all tables in frames, and only the running thread changes or frees those of the
            // lower half.
            let target = unsafe { paging::find(&UserTables, root, page) };
            target.is_some_and(|target| {
                target.is_user && (matches!(access, Access::Read) || target.is_writable)
            })
        })
    }

    pub fn copy_from_user(address: u64, destination: &mut [u8]) -> Result<(), Error> {
        UserBuffer::readable(address, destination.len())?.read(destination)
    }

    pub fn copy_to_user(address: u64, source: &[u8]) -> Result<(), Error> {
        UserBuffer::writable(address, source.len())?.write(source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_end_at_the_borders_of_user_memory() {
        assert_eq!(user_range(USER_START, 1), Some(0x1000..0x1001));
        assert_eq!(user_range(USER_END - 1, 1), Some(USER_END - 1..USER_END));
        assert_eq!(user_range(USER_START, USER_END - USER_START), Some(USER_START..USER_END));
        let refused = [
            (0, 1),
            (USER_START - 1, 2),
            (USER_END, 1),
            (USER_END - 1, 2),
            (USER_START, u64::MAX),
            (u64::MAX, 1),
            (u64::MAX, 2),
            (0xffff_8000_0000_0000, 1),
            (1 << 47, 1),
        ];
        for (address, byte_length) in refused {
            assert_eq!(user_range(address, byte_length), None, "{address:#x}, {byte_length}");
        }
    }
}
