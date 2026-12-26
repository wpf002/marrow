//! The frames of an object of shared memory.

use super::{allocate_user_frame, direct_map_address, free_frame};
use abi::layout::PAGE_SIZE;
use core::ptr::with_exposed_provenance_mut;

const ENTRIES: u64 = PAGE_SIZE / size_of::<u64>() as u64;

/// Cleared frames, listed in frames of their own: one names up to 512 others, each of which names up
/// to 512 frames with data. So the kernel's heap isn't needed.
#[derive(Clone, Copy, Debug)]
pub struct SharedFrames {
    root: u64,
    pages: u64,
}

fn entry(table: u64, index: u64) -> *mut u64 {
    let address = direct_map_address(table) + index * size_of::<u64>() as u64;
    with_exposed_provenance_mut(address as usize)
}

fn read_entry(table: u64, index: u64) -> u64 {
    // SAFETY: the callers pass a frame of an object's lists, which only the kernel uses, and an index
    // below `ENTRIES`. The direct map has it.
    unsafe { entry(table, index).read() }
}

fn write_entry(table: u64, index: u64, frame: u64) {
    // SAFETY: as in `read_entry`. The list is written only while the object is made.
    unsafe { entry(table, index).write(frame) }
}

impl SharedFrames {
    /// `None` if there aren't enough frames. `pages` is at most 512 * 512.
    pub fn allocate(pages: u64) -> Option<Self> {
        assert!(pages <= ENTRIES * ENTRIES, "an object can't be that large");
        let frames = Self { root: allocate_user_frame()?, pages };
        for page in 0..pages {
            if frames.add(page).is_none() {
                // SAFETY: nobody else knows the frames yet.
                unsafe { frames.free() };
                return None;
            }
        }
        Some(frames)
    }

    fn add(&self, page: u64) -> Option<()> {
        let (index, offset) = (page / ENTRIES, page % ENTRIES);
        if offset == 0 {
            write_entry(self.root, index, allocate_user_frame()?);
        }
        write_entry(read_entry(self.root, index), offset, allocate_user_frame()?);
        Some(())
    }

    pub fn pages(&self) -> u64 {
        self.pages
    }

    /// The physical address of a page.
    pub fn frame(&self, page: u64) -> u64 {
        assert!(page < self.pages, "the object has fewer pages");
        read_entry(read_entry(self.root, page / ENTRIES), page % ENTRIES)
    }

    /// Gives all frames back. Also works if only the first ones were added.
    ///
    /// # Safety
    /// Nothing may use the frames any more, page tables included.
    pub unsafe fn free(self) {
        for index in 0..self.pages.div_ceil(ENTRIES) {
            let list = read_entry(self.root, index);
            if list == 0 {
                break;
            }
            for frame in (0..ENTRIES).map(|offset| read_entry(list, offset)) {
                if frame != 0 {
                    // SAFETY: `add` allocated it for this object alone, and the caller vouches that
                    // it isn't in use.
                    unsafe { free_frame(frame) };
                }
            }
            // SAFETY: as above.
            unsafe { free_frame(list) };
        }
        // SAFETY: as above.
        unsafe { free_frame(self.root) };
    }
}
