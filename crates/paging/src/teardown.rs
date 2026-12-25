//! Taking an address space apart, one frame at a time.

use super::{ADDRESS_MASK, ENTRY_COUNT, LOWER_HALF_ENTRIES, PRESENT, ROOT_LEVEL, TableMemory};

const LEVEL_COUNT: usize = ROOT_LEVEL as usize + 1;

/// Hands out the physical address of every frame that belongs to the lower half: the pages, then
/// each table after everything below it, and the root last. Whoever gets a frame owns it. A
/// teardown that is dropped halfway leaks the rest.
///
/// The lower half must hold 4 KiB pages only, as [`super::PageTables::map_user_page`] makes them.
pub struct Teardown<Memory> {
    memory: Memory,
    /// The table at each level that the walk is in, and the next entry to look at.
    tables: [u64; LEVEL_COUNT],
    indices: [usize; LEVEL_COUNT],
    /// `None` once the root has been handed out.
    level: Option<usize>,
}

impl<Memory: TableMemory> Teardown<Memory> {
    pub(super) fn new(memory: Memory, root: u64) -> Self {
        let mut tables = [0; LEVEL_COUNT];
        tables[ROOT_LEVEL as usize] = root;
        Self { memory, tables, indices: [0; LEVEL_COUNT], level: Some(ROOT_LEVEL as usize) }
    }
}

impl<Memory: TableMemory> Iterator for Teardown<Memory> {
    type Item = u64;

    fn next(&mut self) -> Option<u64> {
        loop {
            let level = self.level?;
            let is_root = level == ROOT_LEVEL as usize;
            let entry_count = if is_root { LOWER_HALF_ENTRIES } else { ENTRY_COUNT };
            let index = self.indices[level];
            if index == entry_count {
                self.level = (!is_root).then_some(level + 1);
                return Some(self.tables[level]);
            }
            self.indices[level] += 1;
            // SAFETY: the table is the root or was linked from a present entry one level up. It
            // is handed out only after its last entry has been read.
            let entry = unsafe { self.memory.entry(self.tables[level], index) };
            if entry & PRESENT == 0 {
                continue;
            }
            let frame = entry & ADDRESS_MASK;
            if level == 0 {
                return Some(frame);
            }
            self.level = Some(level - 1);
            self.tables[level - 1] = frame;
            self.indices[level - 1] = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{ContiguousTables, PageTables, Permissions, Table};
    use alloc::vec;
    use alloc::vec::Vec;
    use bootinfo::layout::{KERNEL_HEAP_BASE, PAGE_SIZE};

    const TABLES_AT: u64 = 0x70_0000;

    #[test]
    fn a_teardown_hands_out_each_lower_frame_once_and_the_root_last() {
        const PAGES: [u64; 5] = [0x1000, 0x2000, 0x40_0000, 1 << 39, (1 << 47) - 4096];
        // The root and 128 shared tables, three each for the first, fourth and fifth page, and one
        // more for the third.
        let mut tables = vec![Table::EMPTY; 1 + 128 + 3 * 3 + 1];
        let mut space = PageTables::new(ContiguousTables::new(&mut tables, TABLES_AT)).unwrap();
        space.complete_root(KERNEL_HEAP_BASE).unwrap();
        for (page, frame) in PAGES.into_iter().zip(1..) {
            space.map_user_page(page, frame * PAGE_SIZE, Permissions::ReadWrite).unwrap();
        }
        // SAFETY: the CPU doesn't use these tables. An unmapped page is no longer handed out.
        let teardown = unsafe {
            assert_eq!(space.unmap(PAGES[1]), Ok(2 * PAGE_SIZE));
            space.into_teardown()
        };
        let mut frames: Vec<u64> = teardown.collect();
        assert_eq!(frames.pop(), Some(TABLES_AT));
        frames.sort_unstable();
        let expected: Vec<u64> = [1, 3, 4, 5]
            .map(|frame| frame * PAGE_SIZE)
            .into_iter()
            .chain((129..139).map(|table| TABLES_AT + table * PAGE_SIZE))
            .collect();
        assert_eq!(frames, expected);
    }

    #[test]
    fn an_empty_space_is_only_its_root() {
        let mut tables = [Table::EMPTY];
        let space = PageTables::new(ContiguousTables::new(&mut tables, TABLES_AT)).unwrap();
        // SAFETY: the CPU doesn't use these tables.
        let mut teardown = unsafe { space.into_teardown() };
        assert_eq!(teardown.next(), Some(TABLES_AT));
        assert_eq!(teardown.next(), None);
        assert_eq!(teardown.next(), None);
    }
}
