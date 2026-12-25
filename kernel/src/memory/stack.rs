//! Kernel stacks with an unmapped guard page below them.

use super::stack_slots::{MAX_STACK_PAGES, StackSlots};
use super::{MemoryError, with_address_space};
use crate::sync::SpinLock;
use bootinfo::layout::PAGE_SIZE;

static SLOTS: SpinLock<StackSlots> = SpinLock::new(StackSlots::BOOT_STACK_ONLY);

/// Dropping a stack unmaps it. Whoever makes the CPU use a stack must keep it alive until the CPU
/// has left it.
#[derive(Debug)]
pub struct KernelStack {
    guard_page: u64,
    page_count: u64,
}

impl KernelStack {
    /// The contents are arbitrary. `page_count` doesn't include the guard page.
    pub fn allocate(page_count: u64) -> Result<Self, MemoryError> {
        if !(1..=MAX_STACK_PAGES).contains(&page_count) {
            return Err(MemoryError::StackSize(page_count));
        }
        let guard_page = SLOTS.lock().take().ok_or(MemoryError::OutOfStackSlots)?;
        with_address_space(|space| space.map_new_pages(guard_page + PAGE_SIZE, page_count))
            .inspect_err(|_| SLOTS.lock().release(guard_page))?;
        Ok(Self { guard_page, page_count })
    }

    /// The address just past the highest byte, where the stack pointer starts.
    pub fn top(&self) -> u64 {
        self.bottom() + self.page_count * PAGE_SIZE
    }

    /// Start of the unmapped page that an overflow runs into.
    pub fn guard_page(&self) -> u64 {
        self.guard_page
    }

    fn bottom(&self) -> u64 {
        self.guard_page + PAGE_SIZE
    }
}

impl Drop for KernelStack {
    fn drop(&mut self) {
        with_address_space(|space| {
            // SAFETY: `allocate` mapped these pages for this stack alone. Code that used them
            // promised to be done, as the type's documentation demands.
            unsafe { space.unmap_pages(self.bottom(), self.page_count) };
            Ok(())
        })
        .expect("a stack exists only once memory is set up");
        SLOTS.lock().release(self.guard_page);
    }
}

/// How many more stacks there is address space for.
pub fn free_slot_count() -> usize {
    SLOTS.lock().free_count()
}
