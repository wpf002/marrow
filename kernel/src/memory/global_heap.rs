//! The global allocator: a [`Heap`] that maps more pages when it runs out.

use super::heap::Heap;
use super::with_address_space;
use crate::sync::SpinLock;
use bootinfo::layout::{KERNEL_HEAP_BASE, KERNEL_STACKS_BASE, PAGE_SIZE};
use core::alloc::{GlobalAlloc, Layout};
use core::ptr::{NonNull, null_mut, with_exposed_provenance_mut};

/// The heap grows by at least this much, so that small allocations rarely map pages.
pub(super) const GROWTH_STEP: u64 = 1 << 20;

#[global_allocator]
static KERNEL_HEAP: KernelHeap = KernelHeap {
    state: SpinLock::new(GrowingHeap { blocks: Heap::EMPTY, mapped_end: KERNEL_HEAP_BASE }),
};

struct KernelHeap {
    state: SpinLock<GrowingHeap>,
}

struct GrowingHeap {
    blocks: Heap,
    /// Pages from the heap's base to here are mapped and belong to `blocks`.
    mapped_end: u64,
}

impl GrowingHeap {
    fn allocate(&mut self, layout: Layout) -> Option<NonNull<u8>> {
        self.blocks.allocate(layout).or_else(|| {
            self.grow_for(layout)?;
            self.blocks.allocate(layout)
        })
    }

    /// Maps enough pages for `layout` at any alignment, or none.
    fn grow_for(&mut self, layout: Layout) -> Option<()> {
        let needed = (layout.size() as u64)
            .checked_add(layout.align() as u64)?
            .checked_next_multiple_of(PAGE_SIZE)?;
        // Near the end of memory a whole step may no longer be there, but the request itself may.
        self.grow(needed.max(GROWTH_STEP)).or_else(|| self.grow(needed))
    }

    fn grow(&mut self, byte_length: u64) -> Option<()> {
        let start = self.mapped_end;
        let end = start.checked_add(byte_length).filter(|end| *end <= KERNEL_STACKS_BASE)?;
        with_address_space(|space| space.map_new_pages(start, byte_length / PAGE_SIZE)).ok()?;
        self.mapped_end = end;
        let start = NonNull::new(with_exposed_provenance_mut(start as usize))?;
        // SAFETY: the pages were just mapped writable for the heap, and are never unmapped.
        unsafe { self.blocks.add(start, byte_length as usize) };
        Some(())
    }
}

// SAFETY: `Heap` returns memory that is mapped, big enough, aligned and not in use, and the lock
// keeps its state consistent. Neither function unwinds, since a panic halts the kernel.
unsafe impl GlobalAlloc for KernelHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.state.lock().allocate(layout).map_or(null_mut(), NonNull::as_ptr)
    }

    unsafe fn dealloc(&self, start: *mut u8, layout: Layout) {
        let start = NonNull::new(start).expect("null is never allocated");
        // SAFETY: the caller guarantees that `start` came from `alloc` with this layout and is no
        // longer used.
        unsafe { self.state.lock().blocks.deallocate(start, layout) }
    }
}

/// Bytes of address space that the heap has mapped so far. It never shrinks.
pub fn mapped_size() -> u64 {
    KERNEL_HEAP.state.lock().mapped_end - KERNEL_HEAP_BASE
}

/// Bytes in allocated blocks.
pub fn used_size() -> usize {
    KERNEL_HEAP.state.lock().blocks.used_bytes()
}
