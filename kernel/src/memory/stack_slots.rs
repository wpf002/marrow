//! Divides the kernel stack range into slots of equal size. The lowest page of a slot is the
//! guard page, and the stack follows directly above it.

use bootinfo::layout::{BOOT_STACK_TOP, KERNEL_HEAP_BASE, KERNEL_STACKS_BASE, PAGE_SIZE};

const SLOT_PAGES: u64 = 64;
pub const SLOT_SIZE: u64 = SLOT_PAGES * PAGE_SIZE;
pub const MAX_STACK_PAGES: u64 = SLOT_PAGES - 1;
const WORDS: usize = 16;
pub const SLOT_COUNT: usize = WORDS * u64::BITS as usize;

const _: () = {
    assert!(BOOT_STACK_TOP <= KERNEL_STACKS_BASE + SLOT_SIZE, "the boot stack must fit in slot 0");
    assert!(KERNEL_STACKS_BASE > KERNEL_HEAP_BASE, "the heap ends where the stacks start");
};

/// Which slots are taken, one bit each.
pub struct StackSlots {
    taken: [u64; WORDS],
}

impl StackSlots {
    /// Slot 0 belongs to the boot stack for good.
    pub const BOOT_STACK_ONLY: Self = {
        let mut taken = [0; WORDS];
        taken[0] = 1;
        Self { taken }
    };

    /// Takes the lowest free slot and returns the address of its guard page.
    pub fn take(&mut self) -> Option<u64> {
        let slot = (0..SLOT_COUNT).find(|slot| self.word(*slot) & bit(*slot) == 0)?;
        self.taken[slot / u64::BITS as usize] |= bit(slot);
        Some(KERNEL_STACKS_BASE + slot as u64 * SLOT_SIZE)
    }

    pub fn free_count(&self) -> usize {
        self.taken.iter().map(|word| word.count_zeros() as usize).sum()
    }

    /// `guard_page` must come from [`StackSlots::take`].
    pub fn release(&mut self, guard_page: u64) {
        let slot = ((guard_page - KERNEL_STACKS_BASE) / SLOT_SIZE) as usize;
        assert!(self.word(slot) & bit(slot) != 0, "stack slot {slot} was released twice");
        self.taken[slot / u64::BITS as usize] &= !bit(slot);
    }

    fn word(&self, slot: usize) -> u64 {
        self.taken[slot / u64::BITS as usize]
    }
}

const fn bit(slot: usize) -> u64 {
    1 << (slot % u64::BITS as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_follow_the_boot_stack_and_are_reused_lowest_first() {
        let mut slots = StackSlots::BOOT_STACK_ONLY;
        let first = KERNEL_STACKS_BASE + 0x4_0000;
        assert_eq!(slots.take(), Some(first));
        assert_eq!(slots.take(), Some(first + 0x4_0000));
        slots.release(first);
        assert_eq!(slots.take(), Some(first));
        assert_eq!(slots.take(), Some(first + 0x8_0000));
    }

    #[test]
    fn every_slot_can_be_taken_once() {
        let mut slots = StackSlots::BOOT_STACK_ONLY;
        let taken: Vec<u64> = std::iter::from_fn(|| slots.take()).collect();
        assert_eq!(taken.len(), 1023);
        assert_eq!(taken.last(), Some(&(KERNEL_STACKS_BASE + 1023 * 0x4_0000)));
        assert_eq!(slots.free_count(), 0);
        slots.release(taken[500]);
        assert_eq!(slots.free_count(), 1);
        assert_eq!(slots.take(), Some(taken[500]));
    }

    #[test]
    #[should_panic(expected = "stack slot 1 was released twice")]
    fn a_double_release_panics() {
        let mut slots = StackSlots::BOOT_STACK_ONLY;
        let guard_page = slots.take().unwrap();
        slots.release(guard_page);
        slots.release(guard_page);
    }
}
