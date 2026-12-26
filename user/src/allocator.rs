//! The heap of a program, on pages from the kernel.

use crate::single::Single;
use crate::system;
use abi::layout::PAGE_SIZE;
use core::alloc::{GlobalAlloc, Layout};
use core::ptr::{NonNull, null_mut};
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};
use heap::Heap;

/// What the heap grows by at least, so that small blocks don't need a call each.
const GROWTH_BYTES: usize = 64 * 1024;

struct ProgramHeap {
    heap: Single<Heap>,
    has_failed: AtomicBool,
}

#[global_allocator]
static HEAP: ProgramHeap =
    ProgramHeap { heap: Single::new(Heap::EMPTY), has_failed: AtomicBool::new(false) };

/// Whether the last allocation found no memory.
pub fn has_failed() -> bool {
    HEAP.has_failed.load(Relaxed)
}

/// Adds pages that hold at least `layout`. False if the kernel gives none.
fn grow(heap: &mut Heap, layout: Layout) -> bool {
    // The block can start only at a multiple of its alignment.
    let Some(needed) = layout.size().max(heap::UNIT).checked_add(layout.align()) else {
        return false;
    };
    let Some(needed) = needed.checked_next_multiple_of(PAGE_SIZE as usize) else {
        return false;
    };
    // Near the limit there may be room for this block alone.
    for byte_length in [needed.max(GROWTH_BYTES), needed] {
        if let Ok(start) = system::map(byte_length as u64)
            && let Some(start) = NonNull::new(start)
        {
            // SAFETY: the pages are new, so nothing else uses them, and they are never given back.
            unsafe { heap.add(start, byte_length) };
            return true;
        }
    }
    false
}

// SAFETY: `Heap` hands out blocks that fit their layout and don't overlap.
unsafe impl GlobalAlloc for ProgramHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.heap.with(|heap| {
            let block = heap
                .allocate(layout)
                .or_else(|| if grow(heap, layout) { heap.allocate(layout) } else { None });
            self.has_failed.store(block.is_none(), Relaxed);
            block.map_or(null_mut(), NonNull::as_ptr)
        })
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if let Some(block) = NonNull::new(block) {
            // SAFETY: the caller guarantees that the block comes from here with this layout.
            self.heap.with(|heap| unsafe { heap.deallocate(block, layout) });
        }
    }
}
