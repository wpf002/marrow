//! First-fit allocator over a free list that is sorted by address, so that neighbouring free
//! blocks merge. Allocation and freeing take time proportional to the number of free blocks.
//!
//! Every block starts and ends on a multiple of [`UNIT`]. Used blocks carry no header, because
//! the caller of [`Heap::deallocate`] states the size again.
#![cfg_attr(not(test), no_std)]

use core::alloc::Layout;
use core::ops::Range;
use core::ptr::{NonNull, with_exposed_provenance_mut};

/// Smallest block, and the lowest alignment. Exactly one [`FreeBlock`] fits.
pub const UNIT: usize = size_of::<FreeBlock>();
const NO_BLOCK: usize = 0;

/// Stored in the first bytes of each free block.
#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct FreeBlock {
    size: usize,
    /// Address of the next free block, or [`NO_BLOCK`].
    next: usize,
}

pub struct Heap {
    first_free: usize,
    used_bytes: usize,
}

impl Heap {
    pub const EMPTY: Self = Self { first_free: NO_BLOCK, used_bytes: 0 };

    /// Adds free memory, which may adjoin memory added before.
    ///
    /// # Safety
    /// `byte_length` bytes at `start` must be readable and writable, and belong to the heap alone
    /// from now on.
    pub unsafe fn add(&mut self, start: NonNull<u8>, byte_length: usize) {
        let address = start.expose_provenance().get();
        assert!(
            address.is_multiple_of(UNIT) && byte_length.is_multiple_of(UNIT),
            "heap memory at {address:#x} with {byte_length:#x} bytes is misaligned"
        );
        if byte_length > 0 {
            self.insert(address, byte_length);
        }
    }

    /// Bytes in blocks that are allocated, including what their sizes were rounded up by.
    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    /// The memory is uninitialised. `None` if no free block is big enough.
    pub fn allocate(&mut self, layout: Layout) -> Option<NonNull<u8>> {
        let size = block_size(layout)?;
        let mut previous = NO_BLOCK;
        let mut address = self.first_free;
        while address != NO_BLOCK {
            let block = read_block(address);
            if let Some(start) = fit(address, block.size, size, layout.align()) {
                self.carve(previous, address, start..start + size);
                self.used_bytes += size;
                return NonNull::new(with_exposed_provenance_mut(start));
            }
            previous = address;
            address = block.next;
        }
        None
    }

    /// # Safety
    /// `start` must come from [`Heap::allocate`] on this heap with the same `layout`, and nothing
    /// may use the memory any more.
    pub unsafe fn deallocate(&mut self, start: NonNull<u8>, layout: Layout) {
        let size = block_size(layout).expect("a layout that was allocated has a valid block size");
        self.insert(start.expose_provenance().get(), size);
        self.used_bytes -= size;
    }

    /// Takes `used` out of the free block at `address` and keeps what is left on either side.
    fn carve(&mut self, previous: usize, address: usize, used: Range<usize>) {
        let block = read_block(address);
        let end = address + block.size;
        let mut next = block.next;
        if used.end < end {
            write_block(used.end, FreeBlock { size: end - used.end, next });
            next = used.end;
        }
        if address < used.start {
            write_block(address, FreeBlock { size: used.start - address, next });
            next = address;
        }
        self.link(previous, next);
    }

    /// Adds a block to the free list and merges it with free neighbours. Panics if part of it is
    /// free already.
    fn insert(&mut self, address: usize, size: usize) {
        let mut previous = NO_BLOCK;
        let mut next = self.first_free;
        while next != NO_BLOCK && next < address {
            previous = next;
            next = read_block(next).next;
        }
        let mut block = FreeBlock { size, next };
        if next != NO_BLOCK {
            assert!(address + size <= next, "heap block {address:#x} was freed twice");
            if address + size == next {
                let following = read_block(next);
                block = FreeBlock { size: size + following.size, next: following.next };
            }
        }
        if previous != NO_BLOCK {
            let preceding = read_block(previous);
            let preceding_end = previous + preceding.size;
            assert!(preceding_end <= address, "heap block {address:#x} was freed twice");
            if preceding_end == address {
                block.size += preceding.size;
                write_block(previous, block);
                return;
            }
        }
        write_block(address, block);
        self.link(previous, address);
    }

    /// Makes `next` the successor of the block at `previous`, or the first block.
    fn link(&mut self, previous: usize, next: usize) {
        if previous == NO_BLOCK {
            self.first_free = next;
        } else {
            write_block(previous, FreeBlock { next, ..read_block(previous) });
        }
    }
}

/// Bytes that an allocation takes from the heap.
fn block_size(layout: Layout) -> Option<usize> {
    layout.size().max(1).checked_next_multiple_of(UNIT)
}

/// The lowest address in a free block where an allocation fits.
fn fit(address: usize, free_size: usize, size: usize, alignment: usize) -> Option<usize> {
    let start = address.checked_next_multiple_of(alignment.max(UNIT))?;
    let end = start.checked_add(size)?;
    (end <= address + free_size).then_some(start)
}

fn read_block(address: usize) -> FreeBlock {
    // SAFETY: every address passed here is in the free list. The list holds only blocks that the
    // callers of `add` and `deallocate` gave to the heap, all aligned to `UNIT` and at least that
    // long, and `write_block` initialised their first bytes. `add` and `deallocate` exposed the
    // provenance.
    unsafe { with_exposed_provenance_mut::<FreeBlock>(address).read() }
}

fn write_block(address: usize, block: FreeBlock) {
    // SAFETY: `address` is a multiple of `UNIT` inside memory that is free or was just given to
    // the heap, with at least `UNIT` bytes after it, so nothing else uses these bytes. `add` and
    // `deallocate` exposed the provenance.
    unsafe { with_exposed_provenance_mut::<FreeBlock>(address).write(block) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paging::Table;
    use random::Random;

    struct Arena {
        heap: Heap,
        /// Held so that the memory outlives the heap.
        pages: Vec<Table>,
    }

    impl Arena {
        fn new(page_count: usize) -> Self {
            let mut pages = vec![Table::EMPTY; page_count];
            let start = NonNull::new(pages.as_mut_ptr().cast()).unwrap();
            let mut heap = Heap::EMPTY;
            // SAFETY: the pages are owned by the arena and not accessed directly any more.
            unsafe { heap.add(start, page_count * 4096) };
            Self { heap, pages }
        }

        fn base(&self) -> usize {
            self.pages.as_ptr().addr()
        }

        fn allocate(&mut self, size: usize, alignment: usize) -> Option<usize> {
            self.heap.allocate(layout(size, alignment)).map(|start| start.addr().get())
        }

        fn free(&mut self, address: usize, size: usize, alignment: usize) {
            let start = NonNull::new(with_exposed_provenance_mut(address)).unwrap();
            // SAFETY: the tests pass what `allocate` returned and don't touch the memory again.
            // Where one frees a block twice on purpose, the heap panics before it writes.
            unsafe { self.heap.deallocate(start, layout(size, alignment)) }
        }

        /// Offset from the base and size of every free block.
        fn free_blocks(&self) -> Vec<(usize, usize)> {
            let mut blocks = Vec::new();
            let mut address = self.heap.first_free;
            while address != NO_BLOCK {
                let block = read_block(address);
                blocks.push((address - self.base(), block.size));
                address = block.next;
            }
            blocks
        }
    }

    fn layout(size: usize, alignment: usize) -> Layout {
        Layout::from_size_align(size, alignment).unwrap()
    }

    #[test]
    fn blocks_are_split_and_merged_on_both_sides() {
        let mut arena = Arena::new(1);
        let base = arena.base();
        let blocks: Vec<usize> = (0..4).map(|_| arena.allocate(100, 8).unwrap()).collect();
        assert_eq!(blocks, [base, base + 112, base + 224, base + 336]);
        assert_eq!(arena.free_blocks(), [(448, 3648)]);
        assert_eq!(arena.heap.used_bytes(), 448);

        arena.free(blocks[0], 100, 8);
        arena.free(blocks[2], 100, 8);
        assert_eq!(arena.free_blocks(), [(0, 112), (224, 112), (448, 3648)]);
        arena.free(blocks[1], 100, 8);
        assert_eq!(arena.free_blocks(), [(0, 336), (448, 3648)]);
        assert_eq!(arena.heap.used_bytes(), 112);
        arena.free(blocks[3], 100, 8);
        assert_eq!(arena.free_blocks(), [(0, 4096)]);
        assert_eq!(arena.heap.used_bytes(), 0);
    }

    #[test]
    fn alignment_leaves_the_gap_in_front_free() {
        let mut arena = Arena::new(4);
        let base = arena.base();
        assert_eq!(arena.allocate(1, 1), Some(base));
        assert_eq!(arena.allocate(32, 4096), Some(base + 4096));
        assert_eq!(arena.free_blocks(), [(16, 4080), (4128, 4 * 4096 - 4128)]);
        assert_eq!(arena.allocate(4080, 16), Some(base + 16));
        assert_eq!(arena.free_blocks(), [(4128, 4 * 4096 - 4128)]);
    }

    #[test]
    fn requests_that_do_not_fit_fail_and_change_nothing() {
        let mut arena = Arena::new(1);
        assert_eq!(arena.allocate(4097, 1), None);
        assert_eq!(arena.allocate(isize::MAX as usize - 15, 16), None);
        assert_eq!(arena.allocate(16, 1 << 62), None);
        assert_eq!(arena.free_blocks(), [(0, 4096)]);
        assert_eq!(arena.allocate(4096, 4096), Some(arena.base()));
        assert_eq!(arena.allocate(1, 1), None);
        let mut empty = Heap::EMPTY;
        assert_eq!(empty.allocate(layout(1, 1)), None);
    }

    #[test]
    fn added_memory_merges_with_the_free_block_before_it() {
        let mut arena = Arena::new(2);
        let start = arena.allocate(8192, 4096).unwrap();
        for half in [start, start + 4096] {
            let half = NonNull::new(with_exposed_provenance_mut(half)).unwrap();
            // SAFETY: the halves of the only allocation go back to the heap once each.
            unsafe { arena.heap.add(half, 4096) };
        }
        assert_eq!(arena.free_blocks(), [(0, 8192)]);
    }

    #[test]
    #[should_panic(expected = "was freed twice")]
    fn a_double_free_panics() {
        let mut arena = Arena::new(1);
        let first = arena.allocate(64, 16).unwrap();
        arena.allocate(64, 16).unwrap();
        arena.free(first, 64, 16);
        arena.free(first, 64, 16);
    }

    #[test]
    #[should_panic(expected = "was freed twice")]
    fn a_double_free_inside_a_merged_block_panics() {
        let mut arena = Arena::new(1);
        let blocks: Vec<usize> = (0..2).map(|_| arena.allocate(64, 16).unwrap()).collect();
        arena.free(blocks[0], 64, 16);
        arena.free(blocks[1], 64, 16);
        arena.free(blocks[1], 64, 16);
    }

    struct Allocation {
        address: usize,
        size: usize,
        alignment: usize,
        fill: u8,
    }

    impl Allocation {
        fn write(&self) {
            // SAFETY: the allocation is live, and only the test accesses it.
            unsafe {
                with_exposed_provenance_mut::<u8>(self.address).write_bytes(self.fill, self.size);
            }
        }

        fn is_intact(&self) -> bool {
            let start = with_exposed_provenance_mut::<u8>(self.address);
            // SAFETY: the allocation is live, and `write` initialised it.
            let bytes = unsafe { core::slice::from_raw_parts(start, self.size) };
            bytes.iter().all(|byte| *byte == self.fill)
        }
    }

    #[test]
    fn random_use_keeps_contents_alignment_and_separation() {
        const PAGES: usize = 64;
        let mut arena = Arena::new(PAGES);
        let mut random = Random::new(0x5eed);
        let mut live: Vec<Allocation> = Vec::new();
        let mut refused = 0;
        for step in 0..50_000 {
            if random.below(100) < 55 {
                let size_limit = 2 << random.below(13);
                let size = 1 + random.below(size_limit) as usize;
                let alignment = 1 << random.below(13);
                let Some(address) = arena.allocate(size, alignment) else {
                    refused += 1;
                    continue;
                };
                assert!(address.is_multiple_of(alignment));
                assert!(address >= arena.base() && address + size <= arena.base() + PAGES * 4096);
                let overlaps = |other: &Allocation| {
                    address < other.address + other.size && other.address < address + size
                };
                assert!(!live.iter().any(overlaps), "step {step} returned memory in use");
                let allocation = Allocation { address, size, alignment, fill: step as u8 };
                allocation.write();
                live.push(allocation);
            } else if !live.is_empty() {
                let index = random.below(live.len() as u64) as usize;
                let allocation = live.swap_remove(index);
                assert!(allocation.is_intact());
                arena.free(allocation.address, allocation.size, allocation.alignment);
            }
        }
        assert!(refused > 100, "only {refused} requests found the heap full");
        for allocation in live {
            assert!(allocation.is_intact());
            arena.free(allocation.address, allocation.size, allocation.alignment);
        }
        assert_eq!(arena.free_blocks(), [(0, PAGES * 4096)]);
    }
}
