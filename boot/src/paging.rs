//! Builds 4-level x86_64 page tables in a block of memory supplied by the caller.

use bootinfo::layout::PAGE_SIZE;
use core::fmt;

pub const LARGE_PAGE_SIZE: u64 = 2 * 1024 * 1024;

const ENTRY_COUNT: usize = 512;
const INDEX_BITS: u32 = 9;
const PAGE_OFFSET_BITS: u32 = 12;
/// Levels count down from the root (3) to the table of 4 KiB pages (0).
const ROOT_LEVEL: u32 = 3;
const LARGE_PAGE_LEVEL: u32 = 1;

const PRESENT: u64 = 1 << 0;
const WRITABLE: u64 = 1 << 1;
const WRITE_THROUGH: u64 = 1 << 3;
const CACHE_DISABLE: u64 = 1 << 4;
const LARGE_PAGE: u64 = 1 << 7;
const NO_EXECUTE: u64 = 1 << 63;
const ADDRESS_MASK: u64 = 0x000f_ffff_ffff_f000;

/// First address past the lower canonical half.
const LOWER_HALF_END: u64 = 1 << 47;
/// First address of the upper canonical half.
const UPPER_HALF_START: u64 = 0xffff_8000_0000_0000;

/// What the supervisor may do with a page. Writable and executable at once can't be expressed.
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

/// A run of pages. Addresses and length must be multiples of the page size.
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
    OutOfTables {
        capacity: usize,
    },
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
            Self::OutOfTables { capacity } => {
                write!(formatter, "address space needs more than {capacity} page tables")
            }
        }
    }
}

#[repr(C, align(4096))]
#[derive(Clone, Copy)]
pub struct Table([u64; ENTRY_COUNT]);

impl Table {
    pub const EMPTY: Self = Self([0; ENTRY_COUNT]);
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

pub struct PageTables<'a> {
    tables: &'a mut [Table],
    physical_base: u64,
    used: usize,
}

impl<'a> PageTables<'a> {
    /// `tables` must be [`Table::EMPTY`] and lie at `physical_base`. The first one is the root.
    pub fn new(tables: &'a mut [Table], physical_base: u64) -> Result<Self, PagingError> {
        if tables.is_empty() {
            return Err(PagingError::OutOfTables { capacity: 0 });
        }
        Ok(Self { tables, physical_base, used: 1 })
    }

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

    fn map_page(
        &mut self,
        virtual_address: u64,
        leaf: u64,
        leaf_level: u32,
    ) -> Result<(), PagingError> {
        let mut table = 0;
        for level in (leaf_level + 1..=ROOT_LEVEL).rev() {
            table = self.next_table(table, virtual_address, level)?;
        }
        let entry = &mut self.tables[table].0[table_index(virtual_address, leaf_level)];
        if *entry != 0 {
            return Err(PagingError::AlreadyMapped { virtual_address });
        }
        *entry = leaf;
        Ok(())
    }

    /// Follows the entry for `virtual_address` in a table at `level`, adding the table below it
    /// if there is none. Returns the index of that table.
    fn next_table(
        &mut self,
        table: usize,
        virtual_address: u64,
        level: u32,
    ) -> Result<usize, PagingError> {
        let index = table_index(virtual_address, level);
        let entry = self.tables[table].0[index];
        if entry & LARGE_PAGE != 0 {
            return Err(PagingError::AlreadyMapped { virtual_address });
        }
        if entry & PRESENT != 0 {
            return Ok((((entry & ADDRESS_MASK) - self.physical_base) / PAGE_SIZE) as usize);
        }
        let new_table = self.used;
        if new_table == self.tables.len() {
            return Err(PagingError::OutOfTables { capacity: self.tables.len() });
        }
        self.used += 1;
        // Upper levels grant everything because the leaf entry alone decides the permissions.
        let address = self.physical_base + new_table as u64 * PAGE_SIZE;
        self.tables[table].0[index] = address | PRESENT | WRITABLE;
        Ok(new_table)
    }
}

const fn level_shift(level: u32) -> u32 {
    PAGE_OFFSET_BITS + INDEX_BITS * level
}

const fn table_index(virtual_address: u64, level: u32) -> usize {
    (virtual_address >> level_shift(level)) as usize % ENTRY_COUNT
}

const fn leaf_flags(mapping: &Mapping) -> u64 {
    let permissions = match mapping.permissions {
        Permissions::ReadOnly => NO_EXECUTE,
        Permissions::ReadWrite => WRITABLE | NO_EXECUTE,
        Permissions::ReadExecute => 0,
    };
    let caching = match mapping.caching {
        Caching::WriteBack => 0,
        Caching::Uncached => CACHE_DISABLE | WRITE_THROUGH,
    };
    let size = match mapping.page_size {
        PageSize::Small => 0,
        PageSize::Large => LARGE_PAGE,
    };
    PRESENT | permissions | caching | size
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
        let mut page_tables = PageTables::new(&mut tables, TABLES_AT)?;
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
        let mut page_tables = PageTables::new(&mut tables, TABLES_AT).unwrap();
        assert_eq!(page_tables.map(&TEXT), Err(PagingError::OutOfTables { capacity: 3 }));
        assert_eq!(
            PageTables::new(&mut [], TABLES_AT).err(),
            Some(PagingError::OutOfTables { capacity: 0 })
        );
    }
}
