//! Memory that devices access.
//!
//! x86 keeps caches coherent with devices, so the memory is mapped like all other RAM. What is left
//! is the order of accesses, for which this module has one function per case.

use core::fmt;
use core::ptr::NonNull;
use core::sync::atomic::{Ordering, fence};

/// Alignment of every buffer, and the size of the pieces that they are made of.
pub const PAGE_SIZE: usize = bootinfo::layout::PAGE_SIZE as usize;

/// Which addresses a device can use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddressWidth {
    Bits32,
    Bits64,
}

/// There is no free memory of the size within the device's reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutOfDmaMemory;

impl fmt::Display for OutOfDmaMemory {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("not enough free memory that the device can access")
    }
}

/// Orders everything written to a buffer before the write that hands it to the device, which can
/// be to a register or to another place in a buffer.
pub fn before_handing_over() {
    fence(Ordering::Release);
}

/// Orders the read that shows a buffer as the kernel's again before everything read from it.
pub fn after_taking_back() {
    fence(Ordering::Acquire);
}

/// Orders writes to a buffer before later reads from one. Needed where both sides write a flag and
/// then read the other's.
pub fn between_write_and_read() {
    fence(Ordering::SeqCst);
}

/// An integer that a buffer can hold. All bit patterns are valid.
pub trait DmaValue: Copy + private::Sealed {}

mod private {
    pub trait Sealed {}
}

macro_rules! dma_values {
    ($($type:ty)*) => { $(
        impl private::Sealed for $type {}
        impl DmaValue for $type {}
    )* };
}

dma_values!(u8 u16 u32 u64);

/// Physically contiguous memory for one device, aligned to a page.
///
/// The device can change the contents at any time, so every access is volatile, and nothing gives
/// out a reference. A value that is checked must be read once and then not again.
///
/// Dropping a buffer leaks it, because the device may still write to it. [`Self::release`] frees the
/// memory of a device that has stopped.
pub struct DmaBuffer {
    base: NonNull<u8>,
    physical_address: u64,
    byte_length: usize,
}

// SAFETY: the buffer owns its memory, and nothing depends on the thread.
unsafe impl Send for DmaBuffer {}
// SAFETY: a shared buffer can only be read. The device's own accesses are why all are volatile.
unsafe impl Sync for DmaBuffer {}

impl DmaBuffer {
    /// Returns a buffer full of zeros with at least `byte_length` bytes, rounded up to whole pages.
    pub fn allocate(byte_length: usize, width: AddressWidth) -> Result<Self, OutOfDmaMemory> {
        let byte_length = byte_length.checked_next_multiple_of(PAGE_SIZE).ok_or(OutOfDmaMemory)?;
        if byte_length == 0 {
            return Err(OutOfDmaMemory);
        }
        let (base, physical_address) = backing::allocate(byte_length).ok_or(OutOfDmaMemory)?;
        let mut buffer = Self { base, physical_address, byte_length };
        let end = physical_address + byte_length as u64;
        if width == AddressWidth::Bits32 && backing::HAS_PHYSICAL_ADDRESSES && end > 1 << 32 {
            // SAFETY: no device has learned of the buffer.
            unsafe { buffer.release() };
            return Err(OutOfDmaMemory);
        }
        buffer.clear(0, byte_length);
        Ok(buffer)
    }

    /// Frees the memory.
    ///
    /// # Safety
    /// No device may access the buffer any more. A device that has been reset or that has answered
    /// `true` to [`super::pci::PciDevice::stop_dma`] doesn't.
    pub unsafe fn release(self) {
        // SAFETY: the memory came from `allocate`, and the caller vouches for the device.
        unsafe { backing::free(self.base, self.physical_address, self.byte_length) };
    }

    pub fn byte_length(&self) -> usize {
        self.byte_length
    }

    /// The address for the device of the byte at `offset`, which may also be the end.
    pub fn physical_address(&self, offset: usize) -> u64 {
        assert!(offset <= self.byte_length, "offset {offset:#x} is past the end of a DMA buffer");
        self.physical_address + offset as u64
    }

    /// Panics if `offset` is out of range or not a multiple of the value's size.
    #[track_caller]
    pub fn read<T: DmaValue>(&self, offset: usize) -> T {
        // SAFETY: `pointer` checked range and alignment, and every bit pattern is a valid `T`.
        unsafe { self.pointer::<T>(offset).read_volatile() }
    }

    /// Panics as [`Self::read`] does.
    #[track_caller]
    pub fn write<T: DmaValue>(&mut self, offset: usize, value: T) {
        // SAFETY: `pointer` checked range and alignment, and the memory belongs to this buffer.
        unsafe { self.pointer::<T>(offset).write_volatile(value) }
    }

    #[track_caller]
    pub fn copy_to(&self, offset: usize, target: &mut [u8]) {
        self.check_range(offset, target.len());
        for (index, byte) in target.iter_mut().enumerate() {
            *byte = self.read(offset + index);
        }
    }

    #[track_caller]
    pub fn copy_from(&mut self, offset: usize, source: &[u8]) {
        self.check_range(offset, source.len());
        for (index, byte) in source.iter().enumerate() {
            self.write(offset + index, *byte);
        }
    }

    #[track_caller]
    pub fn clear(&mut self, offset: usize, byte_length: usize) {
        self.check_range(offset, byte_length);
        for index in 0..byte_length {
            self.write(offset + index, 0_u8);
        }
    }

    #[track_caller]
    fn pointer<T>(&self, offset: usize) -> *mut T {
        assert!(offset.is_multiple_of(size_of::<T>()), "offset {offset:#x} is not aligned");
        self.check_range(offset, size_of::<T>());
        self.base.as_ptr().wrapping_add(offset).cast()
    }

    #[track_caller]
    fn check_range(&self, offset: usize, byte_length: usize) {
        assert!(
            offset.checked_add(byte_length).is_some_and(|end| end <= self.byte_length),
            "{byte_length:#x} bytes at {offset:#x} are outside a DMA buffer of {:#x}",
            self.byte_length
        );
    }
}

#[cfg(target_os = "none")]
mod backing {
    use super::PAGE_SIZE;
    use crate::memory;
    use core::ptr::{NonNull, with_exposed_provenance_mut};

    pub const HAS_PHYSICAL_ADDRESSES: bool = true;

    pub fn allocate(byte_length: usize) -> Option<(NonNull<u8>, u64)> {
        let physical =
            memory::allocate_contiguous((byte_length / PAGE_SIZE) as u64, PAGE_SIZE as u64)?;
        let address = memory::direct_map_address(physical);
        let base = NonNull::new(with_exposed_provenance_mut(address as usize))?;
        Some((base, physical))
    }

    /// # Safety
    /// The memory must come from [`allocate`] and must not be in use.
    pub unsafe fn free(_base: NonNull<u8>, physical: u64, byte_length: usize) {
        for offset in (0..byte_length).step_by(PAGE_SIZE) {
            // SAFETY: `allocate` got the frames as one run, of which each is freed on its own.
            unsafe { memory::free_frame(physical + offset as u64) };
        }
    }
}

/// On the host a fake device can use the addresses as pointers.
#[cfg(not(target_os = "none"))]
mod backing {
    use super::PAGE_SIZE;
    use alloc::alloc::{Layout, alloc, dealloc};
    use core::ptr::NonNull;

    pub const HAS_PHYSICAL_ADDRESSES: bool = false;

    pub fn allocate(byte_length: usize) -> Option<(NonNull<u8>, u64)> {
        let layout = Layout::from_size_align(byte_length, PAGE_SIZE).ok()?;
        // SAFETY: the caller asks for at least one page.
        let base = NonNull::new(unsafe { alloc(layout) })?;
        Some((base, base.as_ptr().expose_provenance() as u64))
    }

    /// # Safety
    /// The memory must come from [`allocate`] and must not be in use.
    pub unsafe fn free(base: NonNull<u8>, _physical: u64, byte_length: usize) {
        let layout =
            Layout::from_size_align(byte_length, PAGE_SIZE).expect("`allocate` accepted the size");
        // SAFETY: `allocate` used the same layout, and the caller vouches for the rest.
        unsafe { dealloc(base.as_ptr(), layout) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_buffer_is_clear_and_made_of_whole_pages() {
        let mut buffer = DmaBuffer::allocate(PAGE_SIZE + 1, AddressWidth::Bits64).unwrap();
        assert_eq!(buffer.byte_length(), 2 * PAGE_SIZE);
        assert!(buffer.physical_address(0).is_multiple_of(PAGE_SIZE as u64));
        assert!((0..2 * PAGE_SIZE).step_by(8).all(|offset| buffer.read::<u64>(offset) == 0));
        buffer.write(8, 0x1122_3344_u32);
        buffer.copy_from(12, &[5, 6, 7]);
        assert_eq!(buffer.read::<u64>(8), 0x0007_0605_1122_3344);
        let mut copy = [0; 4];
        buffer.copy_to(10, &mut copy);
        assert_eq!(copy, [0x22, 0x11, 5, 6]);
        buffer.clear(9, 4);
        assert_eq!(buffer.read::<u64>(8), 0x0007_0600_0000_0044);
        // SAFETY: there is no device.
        unsafe { buffer.release() };
        assert!(DmaBuffer::allocate(0, AddressWidth::Bits64).is_err());
        assert!(DmaBuffer::allocate(usize::MAX, AddressWidth::Bits64).is_err());
    }

    #[test]
    #[should_panic(expected = "outside a DMA buffer")]
    fn an_access_past_the_end_panics() {
        let buffer = DmaBuffer::allocate(1, AddressWidth::Bits64).unwrap();
        buffer.copy_to(PAGE_SIZE - 1, &mut [0; 2]);
    }

    #[test]
    #[should_panic(expected = "is not aligned")]
    fn an_unaligned_access_panics() {
        DmaBuffer::allocate(1, AddressWidth::Bits64).unwrap().read::<u32>(2);
    }
}
