//! Builds, walks and edits 4-level x86_64 page tables. [`TableMemory`] says where the tables live:
//! the loader uses one contiguous block, the kernel single frames reached through its direct map.
#![no_std]

#[cfg(test)]
extern crate alloc;

mod contiguous;
mod teardown;
mod user;

use bootinfo::layout::PAGE_SIZE;
use core::fmt;

pub use contiguous::{ContiguousTables, Table};
pub use teardown::Teardown;

pub const LARGE_PAGE_SIZE: u64 = 2 * 1024 * 1024;

const ENTRY_COUNT: usize = 512;
const INDEX_BITS: u32 = 9;
const PAGE_OFFSET_BITS: u32 = 12;
/// Levels count down from the root (3) to the table of 4 KiB pages (0).
const ROOT_LEVEL: u32 = 3;
const LARGE_PAGE_LEVEL: u32 = 1;

const PRESENT: u64 = 1 << 0;
const WRITABLE: u64 = 1 << 1;
/// Lets ring 3 use a page, if it is set at every level. Only [`PageTables::map_user_page`] sets it.
const USER: u64 = 1 << 2;
const WRITE_THROUGH: u64 = 1 << 3;
const CACHE_DISABLE: u64 = 1 << 4;
const LARGE_PAGE: u64 = 1 << 7;
const NO_EXECUTE: u64 = 1 << 63;
const ADDRESS_MASK: u64 = 0x000f_ffff_ffff_f000;

/// First address past the lower canonical half.
const LOWER_HALF_END: u64 = 1 << 47;
/// First address of the upper canonical half.
const UPPER_HALF_START: u64 = 0xffff_8000_0000_0000;
const LOWER_HALF_ENTRIES: usize = ENTRY_COUNT / 2;

/// What code may do with a page that it can use at all. Writable and executable at once can't be expressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permissions {
    ReadOnly,
    ReadWrite,
    ReadExecute,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Caching {
    WriteBack,
    Uncached,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageSize {
    Small,
    Large,
}

impl PageSize {
    pub const fn bytes(self) -> u64 {
        match self {
            Self::Small => PAGE_SIZE,
            Self::Large => LARGE_PAGE_SIZE,
        }
    }

    const fn level(self) -> u32 {
        match self {
            Self::Small => 0,
            Self::Large => LARGE_PAGE_LEVEL,
        }
    }
}

/// A run of pages for the supervisor alone. Addresses and length must be multiples of the page size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mapping {
    pub virtual_address: u64,
    pub physical_address: u64,
    pub byte_length: u64,
    pub permissions: Permissions,
    pub caching: Caching,
    pub page_size: PageSize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PagingError {
    /// Misaligned, empty, or outside the canonical or physical address range.
    BadRange {
        virtual_address: u64,
    },
    NullPage,
    AlreadyMapped {
        virtual_address: u64,
    },
    /// No leaf entry, or not one for a 4 KiB page.
    NotMapped {
        virtual_address: u64,
    },
    /// Only the supervisor can use what the table for this address maps.
    SupervisorTable {
        virtual_address: u64,
    },
    OutOfTables {
        capacity: usize,
    },
    OutOfMemory,
}

impl fmt::Display for PagingError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadRange { virtual_address } => {
                write!(formatter, "invalid mapping range at {virtual_address:#x}")
            }
            Self::NullPage => write!(formatter, "refusing to map page 0"),
            Self::AlreadyMapped { virtual_address } => {
                write!(formatter, "{virtual_address:#x} is already mapped")
            }
            Self::NotMapped { virtual_address } => {
                write!(formatter, "no 4 KiB page is mapped at {virtual_address:#x}")
            }
            Self::SupervisorTable { virtual_address } => {
                write!(formatter, "the table for {virtual_address:#x} belongs to the supervisor")
            }
            Self::OutOfTables { capacity } => {
                write!(formatter, "address space needs more than {capacity} page tables")
            }
            Self::OutOfMemory => write!(formatter, "no memory left for a page table"),
        }
    }
}

/// The memory that holds page tables. Tables are named by their physical address.
pub trait TableMemory {
    /// Returns a table with every entry zero that nothing else uses.
    fn allocate(&mut self) -> Result<u64, PagingError>;

    /// # Safety
    /// `table` must be the root or another table of an address space whose tables all lie in this
    /// memory, and `index` must be below 512.
    unsafe fn entry(&self, table: u64, index: usize) -> u64;

    /// # Safety
    /// As for [`TableMemory::entry`]. If the CPU uses the table, the new entry must not take away
    /// or redirect memory that is still in use.
    unsafe fn set_entry(&mut self, table: u64, index: usize, entry: u64);
}

/// An upper bound on the tables needed for `mappings`, including the root. Tables shared by two
/// mappings are counted twice.
pub fn table_capacity(mappings: &[Mapping]) -> usize {
    let tables: u64 = mappings
        .iter()
        .filter(|mapping| mapping.byte_length > 0)
        .map(|mapping| {
            let last = mapping.virtual_address.saturating_add(mapping.byte_length - 1);
            (mapping.page_size.level()..ROOT_LEVEL)
                .map(|level| {
                    let shift = level_shift(level + 1);
                    (last >> shift) - (mapping.virtual_address >> shift) + 1
                })
                .sum::<u64>()
        })
        .sum();
    1 + tables as usize
}

/// An address space that starts out empty.
pub struct PageTables<Memory> {
    memory: Memory,
    root: u64,
}

impl<Memory: TableMemory> PageTables<Memory> {
    pub fn new(mut memory: Memory) -> Result<Self, PagingError> {
        let root = memory.allocate()?;
        Ok(Self { memory, root })
    }

    /// Physical address of the root table.
    pub fn root(&self) -> u64 {
        self.root
    }

    pub fn memory(&self) -> &Memory {
        &self.memory
    }

    /// # Safety
    /// The memory must not be replaced, and it must keep the tables of this address space.
    pub unsafe fn memory_mut(&mut self) -> &mut Memory {
        &mut self.memory
    }

    /// Never changes an existing mapping. After an error, pages before the failing one stay mapped.
    pub fn map(&mut self, mapping: &Mapping) -> Result<(), PagingError> {
        check_range(mapping)?;
        let flags = leaf_flags(mapping);
        for offset in (0..mapping.byte_length).step_by(mapping.page_size.bytes() as usize) {
            self.map_page(
                mapping.virtual_address + offset,
                (mapping.physical_address + offset) | flags,
                mapping.page_size.level(),
            )?;
        }
        Ok(())
    }

    /// The physical address that `virtual_address` is mapped to.
    pub fn translate(&self, virtual_address: u64) -> Option<u64> {
        // SAFETY: `new` allocated the root in `memory`, and `next_table` every table below it.
        unsafe { translate(&self.memory, self.root, virtual_address) }
    }

    /// Removes a 4 KiB page and returns its physical address. Tables left empty are kept for the
    /// next mapping.
    ///
    /// # Safety
    /// Nothing may use the page any more. If the CPU uses these tables, the caller must drop the
    /// page from the TLB before the physical memory is used for something else.
    pub unsafe fn unmap(&mut self, virtual_address: u64) -> Result<u64, PagingError> {
        if !virtual_address.is_multiple_of(PAGE_SIZE) {
            return Err(PagingError::BadRange { virtual_address });
        }
        // SAFETY: as in `translate`.
        let leaf = unsafe { find_leaf(&self.memory, self.root, virtual_address) }
            .filter(|leaf| leaf.level == PageSize::Small.level())
            .ok_or(PagingError::NotMapped { virtual_address })?;
        // SAFETY: `find_leaf` returned a table of this address space, and the caller gave up the
        // page that the entry maps.
        unsafe { self.memory.set_entry(leaf.table, table_index(virtual_address, leaf.level), 0) };
        Ok(leaf.entry & ADDRESS_MASK)
    }

    fn map_page(
        &mut self,
        virtual_address: u64,
        leaf: u64,
        leaf_level: u32,
    ) -> Result<(), PagingError> {
        let mut table = self.root;
        for level in (leaf_level + 1..=ROOT_LEVEL).rev() {
            table = self.next_table(table, virtual_address, level, leaf & USER)?;
        }
        let index = table_index(virtual_address, leaf_level);
        // SAFETY: `table` is the root or came from `next_table`, so it belongs to this address
        // space.
        if unsafe { self.memory.entry(table, index) } != 0 {
            return Err(PagingError::AlreadyMapped { virtual_address });
        }
        // SAFETY: as above, and the entry was empty, so no mapping is lost.
        unsafe { self.memory.set_entry(table, index, leaf) };
        Ok(())
    }

    /// Follows the entry for `virtual_address` in a table of this address space at `level`, adding
    /// the table below it if there is none. `user` is [`USER`] or zero. Returns the address of that
    /// table.
    fn next_table(
        &mut self,
        table: u64,
        virtual_address: u64,
        level: u32,
        user: u64,
    ) -> Result<u64, PagingError> {
        let index = table_index(virtual_address, level);
        // SAFETY: `map_page` passes the root or an earlier result of this function.
        let entry = unsafe { self.memory.entry(table, index) };
        if entry & LARGE_PAGE != 0 {
            return Err(PagingError::AlreadyMapped { virtual_address });
        }
        if entry & PRESENT != 0 {
            if entry & user != user {
                return Err(PagingError::SupervisorTable { virtual_address });
            }
            return Ok(entry & ADDRESS_MASK);
        }
        let new_table = self.memory.allocate()?;
        // Upper levels grant writing and execution because the leaf entry alone decides on them.
        // SAFETY: as above, and the entry was empty, so no mapping is lost.
        unsafe { self.memory.set_entry(table, index, new_table | PRESENT | WRITABLE | user) };
        Ok(new_table)
    }
}

/// Walks the tables under `root` like the CPU does.
///
/// # Safety
/// `root` must be the root of an address space whose tables all lie in `memory`.
pub unsafe fn translate(memory: &impl TableMemory, root: u64, virtual_address: u64) -> Option<u64> {
    // SAFETY: passed on to the caller.
    unsafe { find(memory, root, virtual_address) }.map(|target| target.physical_address)
}

/// What an address is mapped to, and what the tables of all levels together allow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub physical_address: u64,
    pub is_user: bool,
    pub is_writable: bool,
    pub is_executable: bool,
}

/// Like [`translate`], with the permissions.
///
/// # Safety
/// As for [`translate`].
pub unsafe fn find(memory: &impl TableMemory, root: u64, virtual_address: u64) -> Option<Target> {
    // SAFETY: passed on to the caller.
    let leaf = unsafe { find_leaf(memory, root, virtual_address) }?;
    let offset_mask = (1 << level_shift(leaf.level)) - 1;
    Some(Target {
        physical_address: (leaf.entry & ADDRESS_MASK & !offset_mask)
            | (virtual_address & offset_mask),
        is_user: leaf.granted & USER != 0,
        is_writable: leaf.granted & WRITABLE != 0,
        is_executable: !leaf.is_no_execute,
    })
}

/// An entry that maps a page, and where it is.
struct Leaf {
    table: u64,
    level: u32,
    entry: u64,
    /// The bits that are set at every level.
    granted: u64,
    /// True if any level forbids execution.
    is_no_execute: bool,
}

/// # Safety
/// As for [`translate`].
unsafe fn find_leaf(memory: &impl TableMemory, root: u64, virtual_address: u64) -> Option<Leaf> {
    if (LOWER_HALF_END..UPPER_HALF_START).contains(&virtual_address) {
        return None;
    }
    let mut table = root;
    let mut granted = u64::MAX;
    let mut is_no_execute = false;
    for level in (0..=ROOT_LEVEL).rev() {
        // SAFETY: `table` is the root or was linked from a present entry one level up, and the
        // caller guarantees that all of these lie in `memory`.
        let entry = unsafe { memory.entry(table, table_index(virtual_address, level)) };
        if entry & PRESENT == 0 {
            return None;
        }
        granted &= entry;
        is_no_execute |= entry & NO_EXECUTE != 0;
        if level == PageSize::Small.level() || entry & LARGE_PAGE != 0 {
            return Some(Leaf { table, level, entry, granted, is_no_execute });
        }
        table = entry & ADDRESS_MASK;
    }
    None
}

const fn level_shift(level: u32) -> u32 {
    PAGE_OFFSET_BITS + INDEX_BITS * level
}

const fn table_index(virtual_address: u64, level: u32) -> usize {
    (virtual_address >> level_shift(level)) as usize % ENTRY_COUNT
}

const fn permission_flags(permissions: Permissions) -> u64 {
    match permissions {
        Permissions::ReadOnly => NO_EXECUTE,
        Permissions::ReadWrite => WRITABLE | NO_EXECUTE,
        Permissions::ReadExecute => 0,
    }
}

const fn leaf_flags(mapping: &Mapping) -> u64 {
    let caching = match mapping.caching {
        Caching::WriteBack => 0,
        Caching::Uncached => CACHE_DISABLE | WRITE_THROUGH,
    };
    let size = match mapping.page_size {
        PageSize::Small => 0,
        PageSize::Large => LARGE_PAGE,
    };
    PRESENT | permission_flags(mapping.permissions) | caching | size
}

fn check_range(mapping: &Mapping) -> Result<(), PagingError> {
    let Mapping { virtual_address, physical_address, byte_length, .. } = *mapping;
    let page_size = mapping.page_size.bytes();
    let is_aligned = [virtual_address, physical_address, byte_length]
        .iter()
        .all(|value| value.is_multiple_of(page_size));
    let is_canonical = virtual_address
        .checked_add(byte_length)
        .is_some_and(|end| end <= LOWER_HALF_END || virtual_address >= UPPER_HALF_START);
    let is_physical = physical_address
        .checked_add(byte_length)
        .is_some_and(|end| end <= ADDRESS_MASK + PAGE_SIZE);
    if byte_length == 0 || !is_aligned || !is_canonical || !is_physical {
        return Err(PagingError::BadRange { virtual_address });
    }
    if virtual_address == 0 {
        return Err(PagingError::NullPage);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;
    use bootinfo::layout::{DIRECT_MAP_BASE, FRAMEBUFFER_BASE, KERNEL_IMAGE_BASE};

    const TABLES_AT: u64 = 0x70_0000;

    const TEXT: Mapping = Mapping {
        virtual_address: KERNEL_IMAGE_BASE,
        physical_address: 0x12_3000,
        byte_length: 2 * PAGE_SIZE,
        permissions: Permissions::ReadExecute,
        caching: Caching::WriteBack,
        page_size: PageSize::Small,
    };
    const DIRECT: Mapping = Mapping {
        virtual_address: DIRECT_MAP_BASE,
        physical_address: 0,
        byte_length: 1 << 31,
        permissions: Permissions::ReadWrite,
        caching: Caching::WriteBack,
        page_size: PageSize::Large,
    };

    fn build(mappings: &[Mapping]) -> Result<Vec<Table>, PagingError> {
        let mut tables = vec![Table::EMPTY; table_capacity(mappings)];
        let mut page_tables = PageTables::new(ContiguousTables::new(&mut tables, TABLES_AT))?;
        mappings.iter().try_for_each(|mapping| page_tables.map(mapping))?;
        Ok(tables)
    }

    /// Walks the tables like the CPU does and returns the leaf entry.
    fn leaf(tables: &[Table], virtual_address: u64) -> Option<u64> {
        let mut table = 0;
        for shift in [39, 30, 21, 12] {
            let entry = tables[table].0[(virtual_address >> shift) as usize & 0x1ff];
            if entry & 1 == 0 {
                return None;
            }
            assert_eq!(entry & 4, 0, "user bit set");
            if shift == 12 || entry & 0x80 != 0 {
                return Some(entry);
            }
            table = (((entry & 0x000f_ffff_ffff_f000) - TABLES_AT) / 4096) as usize;
        }
        None
    }

    #[test]
    fn index_and_shift_follow_the_architecture() {
        let address = 0xffff_ffff_8020_3abc;
        assert_eq!([3, 2, 1, 0].map(|level| table_index(address, level)), [511, 510, 1, 3]);
        assert_eq!([3, 2, 1, 0].map(level_shift), [39, 30, 21, 12]);
    }

    #[test]
    fn leaf_entries_have_exact_flags() {
        let read_only = Mapping { permissions: Permissions::ReadOnly, ..TEXT };
        let data = Mapping { permissions: Permissions::ReadWrite, ..TEXT };
        let device = Mapping { caching: Caching::Uncached, ..data };
        assert_eq!(leaf_flags(&TEXT), 0x1);
        assert_eq!(leaf_flags(&read_only), 0x8000_0000_0000_0001);
        assert_eq!(leaf_flags(&data), 0x8000_0000_0000_0003);
        assert_eq!(leaf_flags(&device), 0x8000_0000_0000_001b);
        assert_eq!(leaf_flags(&DIRECT), 0x8000_0000_0000_0083);
    }

    #[test]
    fn maps_small_and_large_pages_and_nothing_around_them() {
        let tables = build(&[TEXT, DIRECT]).unwrap();
        assert_eq!(leaf(&tables, KERNEL_IMAGE_BASE), Some(0x12_3001));
        assert_eq!(leaf(&tables, KERNEL_IMAGE_BASE + PAGE_SIZE), Some(0x12_4001));
        assert_eq!(leaf(&tables, KERNEL_IMAGE_BASE + 2 * PAGE_SIZE), None);
        assert_eq!(leaf(&tables, KERNEL_IMAGE_BASE - PAGE_SIZE), None);
        assert_eq!(leaf(&tables, DIRECT_MAP_BASE), Some(0x8000_0000_0000_0083));
        let last = (1 << 31) - LARGE_PAGE_SIZE;
        assert_eq!(leaf(&tables, DIRECT_MAP_BASE + last), Some(0x8000_0000_0000_0083 | last));
        assert_eq!(leaf(&tables, DIRECT_MAP_BASE + (1 << 31)), None);
        assert_eq!(leaf(&tables, 0), None);
    }

    #[test]
    fn capacity_counts_tables_at_every_level() {
        assert_eq!(table_capacity(&[]), 1);
        assert_eq!(table_capacity(&[TEXT]), 4);
        assert_eq!(table_capacity(&[DIRECT]), 1 + 1 + 2);
        let straddling =
            Mapping { virtual_address: FRAMEBUFFER_BASE + LARGE_PAGE_SIZE - PAGE_SIZE, ..TEXT };
        assert_eq!(table_capacity(&[straddling]), 1 + 1 + 1 + 2);
        assert!(build(&[straddling]).is_ok());
    }

    #[test]
    fn rejects_double_mappings_of_either_size() {
        let already = |virtual_address| Some(PagingError::AlreadyMapped { virtual_address });
        assert_eq!(build(&[TEXT, TEXT]).err(), already(KERNEL_IMAGE_BASE));
        let inside_large = Mapping { virtual_address: DIRECT_MAP_BASE, ..TEXT };
        assert_eq!(build(&[DIRECT, inside_large]).err(), already(DIRECT_MAP_BASE));
        assert_eq!(build(&[inside_large, DIRECT]).err(), already(DIRECT_MAP_BASE));
    }

    #[test]
    fn rejects_bad_ranges() {
        let bad = [
            Mapping { byte_length: 0, ..TEXT },
            Mapping { byte_length: 100, ..TEXT },
            Mapping { physical_address: 1, ..TEXT },
            Mapping { physical_address: PAGE_SIZE, ..DIRECT },
            Mapping { physical_address: ADDRESS_MASK, ..TEXT },
            Mapping { virtual_address: LOWER_HALF_END - PAGE_SIZE, ..TEXT },
            Mapping { virtual_address: LOWER_HALF_END, ..TEXT },
            Mapping { virtual_address: u64::MAX - PAGE_SIZE + 1, ..TEXT },
        ];
        for mapping in bad {
            let virtual_address = mapping.virtual_address;
            assert_eq!(build(&[mapping]).err(), Some(PagingError::BadRange { virtual_address }));
        }
        assert_eq!(
            build(&[Mapping { virtual_address: 0, ..TEXT }]).err(),
            Some(PagingError::NullPage)
        );
    }

    #[test]
    fn reports_exhausted_tables() {
        let mut tables = [Table::EMPTY; 3];
        let memory = ContiguousTables::new(&mut tables, TABLES_AT);
        let mut page_tables = PageTables::new(memory).unwrap();
        assert_eq!(page_tables.map(&TEXT), Err(PagingError::OutOfTables { capacity: 3 }));
        assert_eq!(
            PageTables::new(ContiguousTables::new(&mut [], TABLES_AT)).err(),
            Some(PagingError::OutOfTables { capacity: 0 })
        );
    }

    #[test]
    fn translates_through_both_page_sizes() {
        let mut tables = vec![Table::EMPTY; table_capacity(&[TEXT, DIRECT])];
        let memory = ContiguousTables::new(&mut tables, TABLES_AT);
        let mut page_tables = PageTables::new(memory).unwrap();
        page_tables.map(&TEXT).unwrap();
        page_tables.map(&DIRECT).unwrap();
        assert_eq!(page_tables.root(), TABLES_AT);
        assert_eq!(page_tables.translate(KERNEL_IMAGE_BASE + 0x1abc), Some(0x12_4abc));
        assert_eq!(page_tables.translate(DIRECT_MAP_BASE + 0x1234_5678), Some(0x1234_5678));
        assert_eq!(page_tables.translate(KERNEL_IMAGE_BASE + 2 * PAGE_SIZE), None);
        assert_eq!(page_tables.translate(DIRECT_MAP_BASE + (1 << 31)), None);
        assert_eq!(page_tables.translate(0), None);
        let non_canonical = DIRECT_MAP_BASE & (u64::MAX >> 16);
        assert_eq!(page_tables.translate(non_canonical), None);
    }

    #[test]
    fn unmaps_one_small_page_and_allows_mapping_it_again() {
        let mut tables = vec![Table::EMPTY; table_capacity(&[TEXT, DIRECT])];
        let memory = ContiguousTables::new(&mut tables, TABLES_AT);
        let mut page_tables = PageTables::new(memory).unwrap();
        page_tables.map(&TEXT).unwrap();
        page_tables.map(&DIRECT).unwrap();
        // SAFETY: the CPU doesn't use these tables, so no mapped page is in use.
        let mut unmap = |virtual_address| unsafe { page_tables.unmap(virtual_address) };

        assert_eq!(unmap(KERNEL_IMAGE_BASE), Ok(0x12_3000));
        for virtual_address in [KERNEL_IMAGE_BASE, DIRECT_MAP_BASE, FRAMEBUFFER_BASE] {
            assert_eq!(unmap(virtual_address), Err(PagingError::NotMapped { virtual_address }));
        }
        let virtual_address = KERNEL_IMAGE_BASE + 1;
        assert_eq!(unmap(virtual_address), Err(PagingError::BadRange { virtual_address }));

        assert_eq!(page_tables.translate(KERNEL_IMAGE_BASE), None);
        assert_eq!(page_tables.translate(KERNEL_IMAGE_BASE + PAGE_SIZE), Some(0x12_4000));
        assert_eq!(page_tables.translate(DIRECT_MAP_BASE), Some(0));
        let moved = Mapping { physical_address: 0x55_5000, byte_length: PAGE_SIZE, ..TEXT };
        assert_eq!(page_tables.map(&moved), Ok(()));
        assert_eq!(page_tables.translate(KERNEL_IMAGE_BASE), Some(0x55_5000));
    }
}
