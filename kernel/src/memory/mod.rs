//! Physical frames, the kernel's address space, its heap and its stacks.
//!
//! The heap takes [`ADDRESS_SPACE`]'s lock to map pages while it holds its own. Code that holds the
//! address space must therefore never allocate on the heap. See [`crate::sync`] for all locks.

pub mod device_window;
pub mod direct_map;
pub mod error;
pub mod frames;
pub mod map_window;
pub mod memory_map;
pub mod objects;
pub mod shared_window;
pub mod stack_slots;
pub mod user_buffer;

#[cfg(target_os = "none")]
mod address_space;
#[cfg(target_os = "none")]
pub mod global_heap;
#[cfg(target_os = "none")]
pub mod shared_frames;
#[cfg(target_os = "none")]
pub mod shared_memory;
#[cfg(target_os = "none")]
pub mod stack;
#[cfg(all(target_os = "none", feature = "guest-tests"))]
pub mod stress;
#[cfg(target_os = "none")]
pub mod user_space;

pub use error::MemoryError;

#[cfg(target_os = "none")]
pub use kernel_memory::*;

#[cfg(target_os = "none")]
mod kernel_memory {
    use super::address_space::{AddressSpace, clear_frame};
    use super::memory_map::MemoryMap;
    use super::{MemoryError, global_heap};
    use crate::arch::mmu::{self, MissingProtection};
    use crate::handoff::Handoff;
    use crate::info;
    use crate::sync::{SpinLock, ThreadLock};
    use alloc::vec::Vec;
    use bootinfo::layout::{DIRECT_MAP_BASE, DIRECT_MAP_CAPACITY, PAGE_SIZE};
    use core::sync::atomic::{AtomicU64, Ordering};

    /// Frames that processes can't get, so that the kernel can still grow its heap and start
    /// threads when they have used up everything else.
    const RESERVED_FRAMES: u64 = 1024;

    /// `None` until [`init`] has switched to the kernel's own page tables.
    static ADDRESS_SPACE: SpinLock<Option<AddressSpace>> = SpinLock::new(None);
    /// Physical address of the kernel's root page table. Zero until [`init`] has loaded it.
    static KERNEL_ROOT: AtomicU64 = AtomicU64::new(0);

    /// Frames that were free when [`init`] had finished.
    static FRAMES_AFTER_BOOT: AtomicU64 = AtomicU64::new(0);

    /// Replaces the loader's page tables and makes frames, heap and kernel stacks available.
    ///
    /// # Safety
    /// The kernel must have loaded its own descriptor tables, because the firmware's may lie in
    /// memory that this hands out. `handoff` must describe the running machine.
    pub unsafe fn init(handoff: &Handoff) -> Result<(), MemoryError> {
        let mut current = ADDRESS_SPACE.lock();
        if current.is_some() {
            return Err(MemoryError::AlreadyInitialized);
        }
        let protections = mmu::enable_protections()
            .map_err(|MissingProtection(name)| MemoryError::Protection(name))?;
        info!("protections: {protections}");
        let memory_map = MemoryMap::new(handoff.regions, handoff.info.direct_map_size)?;
        // SAFETY: `current` is empty, so the loader's tables are still in use and nothing has
        // been allocated from the map, and the caller guarantees that the CPU no longer
        // needs the firmware's memory. `handoff` passed the checks in `handoff::read`.
        let mut address_space = unsafe { AddressSpace::build(handoff.info, memory_map) }?;
        // SAFETY: `build` mapped the kernel image, the boot stack this runs on, the framebuffer
        // and the boot information where the loader had them.
        unsafe { mmu::load_page_table_root(address_space.root()) };
        KERNEL_ROOT.store(address_space.root(), Ordering::Relaxed);
        let frames = address_space.frames();
        info!("frames: {} usable, {} free", frames.usable_count(), frames.free_count());
        FRAMES_AFTER_BOOT.store(frames.free_count(), Ordering::Relaxed);
        *current = Some(address_space);
        Ok(())
    }

    /// The page tables of every thread that has no process.
    pub fn kernel_root() -> u64 {
        KERNEL_ROOT.load(Ordering::Relaxed)
    }

    pub fn frames_after_boot() -> u64 {
        FRAMES_AFTER_BOOT.load(Ordering::Relaxed)
    }

    pub(super) fn with_address_space<Value>(
        action: impl FnOnce(&mut AddressSpace) -> Result<Value, MemoryError>,
    ) -> Result<Value, MemoryError> {
        ADDRESS_SPACE.lock().as_mut().map_or(Err(MemoryError::NotInitialized), action)
    }

    /// The physical address behind a kernel address. `None` if it is unmapped or [`init`] hasn't
    /// run.
    pub fn translate(virtual_address: u64) -> Option<u64> {
        ADDRESS_SPACE.lock().as_ref()?.translate(virtual_address)
    }

    /// Maps device registers, uncached and for good, and returns the address of the first. The
    /// range must not contain RAM.
    pub fn map_device(physical: u64, byte_length: u64) -> Result<u64, MemoryError> {
        with_address_space(|space| space.map_device(physical, byte_length))
    }

    /// Where the direct map has `physical`, if that is RAM.
    pub fn direct_map_address(physical: u64) -> u64 {
        assert!(physical < DIRECT_MAP_CAPACITY, "{physical:#x} is past the direct map's range");
        DIRECT_MAP_BASE + physical
    }

    /// Returns the physical address of a free frame with arbitrary contents.
    pub fn allocate_frame() -> Option<u64> {
        ADDRESS_SPACE.lock().as_mut()?.frames().allocate()
    }

    /// Returns a frame full of zeros for a process, or `None` if only the kernel's reserve is left.
    pub fn allocate_user_frame() -> Option<u64> {
        let frame = {
            let mut address_space = ADDRESS_SPACE.lock();
            let frames = address_space.as_mut()?.frames();
            if frames.free_count() <= RESERVED_FRAMES {
                return None;
            }
            frames.allocate()?
        };
        // SAFETY: the frame was free, so nothing else uses it.
        unsafe { clear_frame(frame) };
        Some(frame)
    }

    /// Returns zeros from the kernel's heap for something that a program asked for. `None` if that
    /// could take memory which [`allocate_user_frame`] keeps for the kernel.
    pub fn allocate_for_program(byte_length: usize) -> Option<Vec<u8>> {
        /// What the heap can grow by beyond the length: the step in which it grows, and page tables.
        const EXTRA_FRAMES: u64 = global_heap::GROWTH_STEP / PAGE_SIZE + 8;
        /// Keeps other threads from taking frames after the check.
        static CHECKING: ThreadLock<()> = ThreadLock::new(());
        let checking = CHECKING.lock();
        let needed = (byte_length as u64).div_ceil(PAGE_SIZE) + EXTRA_FRAMES;
        if free_frame_count() <= RESERVED_FRAMES + needed {
            return None;
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(byte_length).ok()?;
        drop(checking);
        bytes.resize(byte_length, 0);
        Some(bytes)
    }

    /// Returns the start of `frame_count` neighbouring frames, aligned to `alignment` bytes, which
    /// must be a power of two. Each frame is freed on its own.
    pub fn allocate_contiguous(frame_count: u64, alignment: u64) -> Option<u64> {
        ADDRESS_SPACE.lock().as_mut()?.frames().allocate_contiguous(frame_count, alignment)
    }

    /// Panics if the frame isn't allocated.
    ///
    /// # Safety
    /// The frame must come from [`allocate_frame`] or [`allocate_contiguous`], and nothing may use
    /// it any more, devices included.
    pub unsafe fn free_frame(physical: u64) {
        ADDRESS_SPACE
            .lock()
            .as_mut()
            .expect("frames exist only once memory is set up")
            .frames()
            .free(physical);
    }

    pub fn free_frame_count() -> u64 {
        ADDRESS_SPACE.lock().as_mut().map_or(0, |space| space.frames().free_count())
    }
}
