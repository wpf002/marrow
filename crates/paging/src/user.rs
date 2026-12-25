//! The parts of an address space that differ between processes.

use super::{
    ADDRESS_MASK, ENTRY_COUNT, LOWER_HALF_END, LOWER_HALF_ENTRIES, PRESENT, PageSize, PageTables,
    PagingError, Permissions, ROOT_LEVEL, TableMemory, Target, Teardown, USER, WRITABLE, find,
    level_shift, permission_flags, table_index,
};
use bootinfo::layout::PAGE_SIZE;

impl<Memory: TableMemory> PageTables<Memory> {
    /// Gives every root entry from the one for `start` on its table, so that these entries never
    /// change again and address spaces made by [`Self::with_upper_half`] stay alike there.
    pub fn complete_root(&mut self, start: u64) -> Result<(), PagingError> {
        assert!(table_index(start, ROOT_LEVEL) >= LOWER_HALF_ENTRIES, "{start:#x} isn't shared");
        for index in table_index(start, ROOT_LEVEL)..ENTRY_COUNT {
            let address =
                u64::MAX << level_shift(ROOT_LEVEL + 1) | (index as u64) << level_shift(ROOT_LEVEL);
            self.next_table(self.root, address, ROOT_LEVEL, 0)?;
        }
        Ok(())
    }

    /// An address space with an empty lower half and the upper half under `shared_root`.
    ///
    /// # Safety
    /// `shared_root` must be the root of an address space whose tables all lie in `memory`. Those
    /// of its upper half must outlive this one.
    pub unsafe fn with_upper_half(memory: Memory, shared_root: u64) -> Result<Self, PagingError> {
        let mut tables = Self::new(memory)?;
        for index in LOWER_HALF_ENTRIES..ENTRY_COUNT {
            // SAFETY: the caller vouches for the shared root, and the CPU doesn't use the new one
            // yet.
            unsafe {
                let entry = tables.memory.entry(shared_root, index);
                tables.memory.set_entry(tables.root, index, entry);
            }
        }
        Ok(tables)
    }

    /// Maps one 4 KiB page of the lower half for ring 3. Never changes an existing mapping.
    pub fn map_user_page(
        &mut self,
        virtual_address: u64,
        physical_address: u64,
        permissions: Permissions,
    ) -> Result<(), PagingError> {
        let is_valid = virtual_address.is_multiple_of(PAGE_SIZE)
            && virtual_address < LOWER_HALF_END
            && physical_address & !ADDRESS_MASK == 0;
        if !is_valid {
            return Err(PagingError::BadRange { virtual_address });
        }
        if virtual_address == 0 {
            return Err(PagingError::NullPage);
        }
        let leaf = physical_address | PRESENT | USER | permission_flags(permissions);
        self.map_page(virtual_address, leaf, PageSize::Small.level())
    }

    /// What `virtual_address` is mapped to, and with which permissions.
    pub fn find(&self, virtual_address: u64) -> Option<Target> {
        // SAFETY: as in `translate`.
        unsafe { find(&self.memory, self.root, virtual_address) }
    }

    /// Gives up the address space, to get back the frames of its lower half.
    ///
    /// # Safety
    /// The CPU must not use the tables any more, nor have entries from them in its TLB.
    pub unsafe fn into_teardown(self) -> Teardown<Memory> {
        Teardown::new(self.memory, self.root)
    }
}

const _: () = assert!(PRESENT | WRITABLE | USER == 7);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Caching, ContiguousTables, Mapping, Table};
    use alloc::vec;
    use alloc::vec::Vec;
    use bootinfo::layout::{KERNEL_HEAP_BASE, KERNEL_IMAGE_BASE};
    use core::cell::RefCell;

    const TABLES_AT: u64 = 0x70_0000;
    const CODE: u64 = 0x40_0000;
    const STACK: u64 = 0x7fff_ffff_e000;

    fn with_tables<Value>(
        count: usize,
        action: impl FnOnce(PageTables<ContiguousTables>) -> Value,
    ) -> (Value, Vec<Table>) {
        let mut tables = vec![Table::EMPTY; count];
        let page_tables = PageTables::new(ContiguousTables::new(&mut tables, TABLES_AT)).unwrap();
        let value = action(page_tables);
        (value, tables)
    }

    fn supervisor_page(virtual_address: u64) -> Mapping {
        Mapping {
            virtual_address,
            physical_address: 0x5000,
            byte_length: PAGE_SIZE,
            permissions: Permissions::ReadWrite,
            caching: Caching::WriteBack,
            page_size: PageSize::Small,
        }
    }

    fn entry_at(table: &Table, virtual_address: u64, level: u32) -> u64 {
        table.0[table_index(virtual_address, level)]
    }

    #[test]
    fn a_user_page_has_the_user_bit_at_every_level() {
        let ((), tables) = with_tables(4, |mut space| {
            space.map_user_page(CODE, 0x1000, Permissions::ReadExecute).unwrap();
            space.map_user_page(CODE + PAGE_SIZE, 0x2000, Permissions::ReadOnly).unwrap();
            space.map_user_page(CODE + 2 * PAGE_SIZE, 0x3000, Permissions::ReadWrite).unwrap();
        });
        for (table, level) in tables.iter().zip([3, 2, 1]) {
            assert_eq!(entry_at(table, CODE, level) & 0xfff, 0x7);
        }
        assert_eq!(entry_at(&tables[3], CODE, 0), 0x1005);
        assert_eq!(entry_at(&tables[3], CODE + PAGE_SIZE, 0), 0x8000_0000_0000_2005);
        assert_eq!(entry_at(&tables[3], CODE + 2 * PAGE_SIZE, 0), 0x8000_0000_0000_3007);
    }

    #[test]
    fn a_supervisor_page_never_has_the_user_bit() {
        for address in [CODE, STACK, KERNEL_HEAP_BASE, KERNEL_IMAGE_BASE] {
            let (target, tables) = with_tables(4, |mut space| {
                space.map(&supervisor_page(address)).unwrap();
                space.find(address).unwrap()
            });
            assert!(!target.is_user && target.is_writable && !target.is_executable);
            assert!(tables.iter().flat_map(|table| table.0).all(|entry| entry & USER == 0));
        }
        // Also next to a user page, where the levels above allow it.
        with_tables(4, |mut space| {
            space.map_user_page(CODE, 0x1000, Permissions::ReadWrite).unwrap();
            space.map(&supervisor_page(CODE + PAGE_SIZE)).unwrap();
            assert!(space.find(CODE).unwrap().is_user);
            assert!(!space.find(CODE + PAGE_SIZE).unwrap().is_user);
        });
    }

    #[test]
    fn user_pages_are_refused_outside_the_lower_half() {
        with_tables(4, |mut space| {
            let mut map =
                |address, frame| space.map_user_page(address, frame, Permissions::ReadOnly);
            for virtual_address in [LOWER_HALF_END, KERNEL_IMAGE_BASE, CODE + 1, 1 << 63] {
                assert_eq!(map(virtual_address, 0), Err(PagingError::BadRange { virtual_address }));
            }
            for frame in [1, 1 << 52, 1 << 63] {
                assert_eq!(map(CODE, frame), Err(PagingError::BadRange { virtual_address: CODE }));
            }
            assert_eq!(map(0, 0), Err(PagingError::NullPage));
        });
    }

    #[test]
    fn a_user_page_never_opens_a_supervisor_table() {
        with_tables(4, |mut space| {
            space.map(&supervisor_page(CODE)).unwrap();
            let virtual_address = CODE + PAGE_SIZE;
            assert_eq!(
                space.map_user_page(virtual_address, 0x1000, Permissions::ReadOnly),
                Err(PagingError::SupervisorTable { virtual_address })
            );
        });
    }

    #[test]
    fn find_reports_what_all_levels_allow() {
        let (target, _) = with_tables(4, |mut space| {
            space.map_user_page(STACK, 0x9000, Permissions::ReadExecute).unwrap();
            assert_eq!(space.find(STACK - PAGE_SIZE), None);
            space.find(STACK + 0x123)
        });
        let expected = Target {
            physical_address: 0x9123,
            is_user: true,
            is_writable: false,
            is_executable: true,
        };
        assert_eq!(target, Some(expected));
    }

    /// Two address spaces with their tables in the same memory, as in the kernel.
    #[derive(Clone, Copy)]
    struct SharedMemory<'a>(&'a RefCell<ContiguousTables<'a>>);

    impl TableMemory for SharedMemory<'_> {
        fn allocate(&mut self) -> Result<u64, PagingError> {
            self.0.borrow_mut().allocate()
        }

        unsafe fn entry(&self, table: u64, index: usize) -> u64 {
            // SAFETY: passed on to the caller.
            unsafe { self.0.borrow().entry(table, index) }
        }

        unsafe fn set_entry(&mut self, table: u64, index: usize, entry: u64) {
            // SAFETY: passed on to the caller.
            unsafe { self.0.borrow_mut().set_entry(table, index, entry) }
        }
    }

    #[test]
    fn a_complete_root_shares_later_mappings_but_no_user_page() {
        let mut tables = vec![Table::EMPTY; 1 + 128 + 4 + 4];
        let memory = RefCell::new(ContiguousTables::new(&mut tables, TABLES_AT));
        let mut kernel = PageTables::new(SharedMemory(&memory)).unwrap();
        kernel.complete_root(KERNEL_HEAP_BASE).unwrap();
        // SAFETY: both address spaces use the same memory, which outlives them.
        let mut process =
            unsafe { PageTables::with_upper_half(SharedMemory(&memory), kernel.root()) }.unwrap();
        for address in [KERNEL_HEAP_BASE, KERNEL_IMAGE_BASE] {
            kernel.map(&supervisor_page(address)).unwrap();
            assert_eq!(process.translate(address), Some(0x5000));
        }
        process.map_user_page(CODE, 0x1000, Permissions::ReadOnly).unwrap();
        assert_eq!(process.translate(CODE), Some(0x1000));
        assert_eq!(kernel.translate(CODE), None);
    }
}
