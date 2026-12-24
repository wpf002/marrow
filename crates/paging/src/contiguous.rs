//! Page tables in one block of memory supplied by the caller.

use crate::{ENTRY_COUNT, PagingError, TableMemory};
use bootinfo::layout::PAGE_SIZE;

#[repr(C, align(4096))]
#[derive(Clone, Copy)]
pub struct Table(pub(crate) [u64; ENTRY_COUNT]);

impl Table {
    pub const EMPTY: Self = Self([0; ENTRY_COUNT]);
}

pub struct ContiguousTables<'a> {
    tables: &'a mut [Table],
    physical_base: u64,
    used: usize,
}

impl<'a> ContiguousTables<'a> {
    /// `tables` must be [`Table::EMPTY`] and lie at `physical_base`. The first one becomes the
    /// root.
    pub fn new(tables: &'a mut [Table], physical_base: u64) -> Self {
        Self { tables, physical_base, used: 0 }
    }

    fn position(&self, table: u64) -> usize {
        ((table - self.physical_base) / PAGE_SIZE) as usize
    }
}

impl TableMemory for ContiguousTables<'_> {
    fn allocate(&mut self) -> Result<u64, PagingError> {
        if self.used == self.tables.len() {
            return Err(PagingError::OutOfTables { capacity: self.tables.len() });
        }
        let address = self.physical_base + self.used as u64 * PAGE_SIZE;
        self.used += 1;
        Ok(address)
    }

    unsafe fn entry(&self, table: u64, index: usize) -> u64 {
        self.tables[self.position(table)].0[index]
    }

    unsafe fn set_entry(&mut self, table: u64, index: usize, entry: u64) {
        let position = self.position(table);
        self.tables[position].0[index] = entry;
    }
}
