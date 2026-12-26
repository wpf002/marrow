//! The memory of one process.

use super::address_space::{read_entry, write_entry};
use super::objects::ObjectId;
use super::shared_window::SharedWindow;
use super::{
    allocate_user_frame, direct_map_address, free_frame, kernel_root, map_window, shared_memory,
};
use crate::arch::mmu;
use abi::Error;
use abi::layout::{ARGUMENTS_START, PAGE_SIZE, STACK_BOTTOM, STACK_TOP};
use core::mem::ManuallyDrop;
use core::ptr::with_exposed_provenance_mut;
use elf::{Image, Segment};
use paging::{PageTables, PagingError, Permissions, TableMemory};

/// Page tables of processes, in frames from the kernel's allocator. Takes the address space's lock
/// for each frame, never for longer.
pub(super) struct UserTables;

impl TableMemory for UserTables {
    fn allocate(&mut self) -> Result<u64, PagingError> {
        allocate_user_frame().ok_or(PagingError::OutOfMemory)
    }

    unsafe fn entry(&self, table: u64, index: usize) -> u64 {
        // SAFETY: passed on to the caller.
        unsafe { read_entry(table, index) }
    }

    unsafe fn set_entry(&mut self, table: u64, index: usize, entry: u64) {
        // SAFETY: passed on to the caller.
        unsafe { write_entry(table, index, entry) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutOfMemory;

impl From<PagingError> for OutOfMemory {
    fn from(error: PagingError) -> Self {
        assert!(error == PagingError::OutOfMemory, "can't map a user page: {error}");
        Self
    }
}

/// Owns every frame behind its lower half and the tables that map them, except shared memory, to
/// which it has references. Must not be dropped while
/// the CPU uses it.
pub struct UserSpace {
    tables: ManuallyDrop<PageTables<UserTables>>,
    /// Pages from [`UserSpace::map`].
    mapped_pages: u64,
    /// All others except shared ones.
    loaded_pages: u64,
    shared: SharedWindow<ObjectId>,
}

impl UserSpace {
    /// The lower half is empty.
    pub fn new() -> Result<Self, OutOfMemory> {
        // SAFETY: the kernel's tables are in frames as well, and never go away.
        let tables = unsafe { PageTables::with_upper_half(UserTables, kernel_root()) }?;
        Ok(Self {
            tables: ManuallyDrop::new(tables),
            mapped_pages: 0,
            loaded_pages: 0,
            shared: SharedWindow::EMPTY,
        })
    }

    /// Physical address of the root table.
    pub fn root(&self) -> u64 {
        self.tables.root()
    }

    /// Maps the segments of a program, with a copy of their data, and its stack. `image` must have
    /// been checked against the range for programs.
    pub fn load(&mut self, image: &Image) -> Result<(), OutOfMemory> {
        for segment in image.segments() {
            self.load_segment(segment)?;
        }
        for page in (STACK_BOTTOM..STACK_TOP).step_by(PAGE_SIZE as usize) {
            self.load_page(page, Permissions::ReadWrite, &[])?;
        }
        Ok(())
    }

    /// Maps a copy of the argument block of a program.
    pub fn load_arguments(&mut self, block: &[u8]) -> Result<(), OutOfMemory> {
        let pages = (ARGUMENTS_START..).step_by(PAGE_SIZE as usize);
        block
            .chunks(PAGE_SIZE as usize)
            .zip(pages)
            .try_for_each(|(data, page)| self.load_page(page, Permissions::ReadWrite, data))
    }

    /// Pages that belong to the program alone.
    pub fn page_count(&self) -> u64 {
        self.loaded_pages + self.mapped_pages
    }

    fn load_page(
        &mut self,
        virtual_address: u64,
        permissions: Permissions,
        data: &[u8],
    ) -> Result<(), OutOfMemory> {
        self.map_new_page(virtual_address, permissions, data)?;
        self.loaded_pages += 1;
        Ok(())
    }

    fn load_segment(&mut self, segment: &Segment) -> Result<(), OutOfMemory> {
        let mut chunks = segment.data.chunks(PAGE_SIZE as usize);
        for offset in (0..segment.mapped_size()).step_by(PAGE_SIZE as usize) {
            let data = chunks.next().unwrap_or_default();
            self.load_page(segment.virtual_address + offset, segment.permissions, data)?;
        }
        Ok(())
    }

    /// Maps a new page that starts with `data`, at most a page, and is zero after that.
    fn map_new_page(
        &mut self,
        virtual_address: u64,
        permissions: Permissions,
        data: &[u8],
    ) -> Result<(), OutOfMemory> {
        let frame = allocate_user_frame().ok_or(OutOfMemory)?;
        assert!(data.len() <= PAGE_SIZE as usize, "the data doesn't fit in a page");
        let start = with_exposed_provenance_mut::<u8>(direct_map_address(frame) as usize);
        // SAFETY: the frame is new, so nothing else uses it, and the direct map has it writable.
        // The assertion checked the length.
        unsafe { start.copy_from_nonoverlapping(data.as_ptr(), data.len()) };
        self.tables.map_user_page(virtual_address, frame, permissions).map_err(|error| {
            // SAFETY: the frame was allocated above, and no page leads to it.
            unsafe { free_frame(frame) };
            error.into()
        })
    }

    /// As [`abi::Call::Map`]. Without a long enough gap between the pages mapped before, the limit
    /// is reached as well.
    pub fn map(&mut self, byte_length: u64) -> Result<u64, Error> {
        let page_count = map_window::requested_pages(byte_length, self.mapped_pages)?;
        let is_mapped = |page| self.tables.translate(map_window::address(page)).is_some();
        let first = map_window::find_free_run(page_count, is_mapped).ok_or(Error::LimitReached)?;
        for page in first..first + page_count {
            if self.map_new_page(map_window::address(page), Permissions::ReadWrite, &[]).is_err() {
                (first..page).for_each(|page| self.unmap_page(page));
                return Err(Error::OutOfMemory);
            }
            self.mapped_pages += 1;
        }
        Ok(map_window::address(first))
    }

    /// As [`abi::Call::Unmap`].
    pub fn unmap(&mut self, address: u64, byte_length: u64) -> Result<(), Error> {
        let mut pages = map_window::named_pages(address, byte_length)?;
        if pages.clone().any(|page| self.tables.translate(map_window::address(page)).is_none()) {
            return Err(Error::InvalidArgument);
        }
        pages.try_for_each(|page| {
            self.unmap_page(page);
            Ok(())
        })
    }

    /// As [`abi::Call::MapSharedMemory`]. The caller has a reference to the object.
    pub fn map_shared(&mut self, object: ObjectId, is_writable: bool) -> Result<u64, Error> {
        let frames = shared_memory::frames(object);
        let permissions = if is_writable { Permissions::ReadWrite } else { Permissions::ReadOnly };
        let start = self.shared.insert(object, frames.pages())?;
        for page in 0..frames.pages() {
            let address = start + page * PAGE_SIZE;
            if self.tables.map_user_page(address, frames.frame(page), permissions).is_err() {
                self.shared.remove(start);
                self.unmap_shared_pages(start, page);
                return Err(Error::OutOfMemory);
            }
        }
        shared_memory::retain(object);
        Ok(start)
    }

    /// As [`abi::Call::UnmapSharedMemory`].
    pub fn unmap_shared(&mut self, address: u64) -> Result<(), Error> {
        let (object, pages) = self.shared.remove(address).ok_or(Error::InvalidArgument)?;
        self.unmap_shared_pages(address, pages);
        shared_memory::release(object);
        Ok(())
    }

    fn unmap_shared_pages(&mut self, start: u64, pages: u64) {
        for address in (0..pages).map(|page| start + page * PAGE_SIZE) {
            // SAFETY: only the program uses the page, and it gave it up or never got its address. The
            // frame belongs to the object, which lives until all its entries are gone.
            if let Err(error) = unsafe { self.tables.unmap(address) } {
                panic!("can't unmap a shared page: {error}");
            }
            mmu::flush_page(address);
        }
    }

    /// The page must come from [`Self::map`].
    fn unmap_page(&mut self, page: u64) {
        let address = map_window::address(page);
        // SAFETY: only the program uses the page. It gave the page up or never got its address. The
        // TLB entry is dropped before the frame is freed.
        match unsafe { self.tables.unmap(address) } {
            Ok(frame) => {
                mmu::flush_page(address);
                self.mapped_pages -= 1;
                // SAFETY: `map_new_page` allocated the frame for this page alone.
                unsafe { free_frame(frame) };
            }
            Err(error) => panic!("can't unmap a user page: {error}"),
        }
    }
}

impl Drop for UserSpace {
    /// Frees one frame at a time, so interrupts are never masked for long.
    fn drop(&mut self) {
        assert!(mmu::page_table_root() != self.root(), "the CPU still uses this address space");
        while let Some(address) = self.shared.first_address() {
            self.unmap_shared(address).expect("something is mapped there");
        }
        // SAFETY: the tables are taken once. The CPU left them by loading another root, which also
        // emptied the TLB.
        let teardown = unsafe { ManuallyDrop::take(&mut self.tables).into_teardown() };
        for frame in teardown {
            // SAFETY: each frame was allocated for this address space, and is handed out once.
            unsafe { free_frame(frame) };
        }
    }
}
