//! The kernel's own page tables, which replace the loader's.

use super::device_window::DeviceWindow;
use super::direct_map::for_each_mapping;
use super::frames::{FrameAllocator, place_bitmap};
use super::memory_map::MemoryMap;
use super::{MemoryError, direct_map_address};
use crate::arch::{mmu, physical_address_limit};
use bootinfo::layout::{
    BOOT_STACK_BOTTOM, BOOT_STACK_TOP, FRAMEBUFFER_BASE, KERNEL_HEAP_BASE, KERNEL_IMAGE_BASE,
    PAGE_SIZE,
};
use bootinfo::{BootInfo, FramebufferInfo, MemoryRegion};
use core::ops::Range;
use core::ptr::with_exposed_provenance_mut;
use core::sync::atomic::{Ordering, compiler_fence};
use paging::{Caching, Mapping, PageSize, PageTables, PagingError, Permissions, TableMemory};

const ENTRIES_PER_TABLE: usize = PAGE_SIZE as usize / size_of::<u64>();

// Only the addresses of these symbols mean anything. The linker script defines them.
unsafe extern "C" {
    static __rodata_start: u8;
    static __data_start: u8;
    static __kernel_end: u8;
}

/// Page tables in single frames, reached through the direct map. The loader's direct map and the
/// kernel's have all RAM at the same addresses, so this works before and after the switch.
struct FrameTables {
    frames: FrameAllocator<'static>,
}

impl TableMemory for FrameTables {
    fn allocate(&mut self) -> Result<u64, PagingError> {
        let table = self.frames.allocate().ok_or(PagingError::OutOfMemory)?;
        // SAFETY: the frame was free, so nothing else uses it.
        unsafe { clear_frame(table) };
        Ok(table)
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

/// # Safety
/// Nothing may use the frame, which must come from the frame allocator.
pub(super) unsafe fn clear_frame(frame: u64) {
    // SAFETY: the direct map has all frames of the allocator writable, and the caller vouches for
    // the rest.
    unsafe { entry_pointer(frame, 0).write_bytes(0, ENTRIES_PER_TABLE) };
}

/// # Safety
/// As for [`TableMemory::entry`], for tables in single frames.
pub(super) unsafe fn read_entry(table: u64, index: usize) -> u64 {
    // SAFETY: the caller guarantees that this is an entry of a table in RAM. Volatile because the
    // CPU sets accessed and dirty bits in tables that it uses.
    unsafe { entry_pointer(table, index).read_volatile() }
}

/// # Safety
/// As for [`TableMemory::set_entry`], for tables in single frames.
pub(super) unsafe fn write_entry(table: u64, index: usize, entry: u64) {
    // Finishes earlier writes to a table that this entry links, or to a page that it unmaps.
    compiler_fence(Ordering::SeqCst);
    // SAFETY: as for `read_entry`, and the caller vouches for the new value.
    unsafe { entry_pointer(table, index).write_volatile(entry) }
}

fn entry_pointer(table: u64, index: usize) -> *mut u64 {
    with_exposed_provenance_mut::<u64>(direct_map_address(table) as usize).wrapping_add(index)
}

pub struct AddressSpace {
    tables: PageTables<FrameTables>,
    memory: MemoryMap<'static>,
    devices: DeviceWindow,
}

impl AddressSpace {
    /// Builds the tables without loading them.
    ///
    /// # Safety
    /// The loader's tables must be in use, `boot_info` and `memory` must describe the machine as
    /// stated in [`bootinfo`], and nothing may use memory that `memory` calls usable.
    pub unsafe fn build(
        boot_info: &BootInfo,
        memory: MemoryMap<'static>,
    ) -> Result<Self, MemoryError> {
        // SAFETY: passed on to the caller.
        let frames = unsafe { create_frame_allocator(memory) }?;
        let framebuffer = boot_info.screen().map(framebuffer_mapping);
        let framebuffer_end = framebuffer
            .as_ref()
            .map_or(FRAMEBUFFER_BASE, |mapping| mapping.virtual_address + mapping.byte_length);
        let mut space = Self {
            tables: PageTables::new(FrameTables { frames })?,
            memory,
            devices: DeviceWindow::after(framebuffer_end),
        };
        let loader_root = mmu::page_table_root();

        let constant_image = space.map_image(loader_root)?;
        space.map_in_place(
            loader_root,
            BOOT_STACK_BOTTOM..BOOT_STACK_TOP,
            Permissions::ReadWrite,
        )?;
        for_each_mapping(memory, &constant_image, |mapping| space.tables.map(mapping))?;
        if let Some(framebuffer) = &framebuffer {
            space.tables.map(framebuffer)?;
        }
        // The direct map below never changes, so processes can share the whole upper half.
        space.tables.complete_root(KERNEL_HEAP_BASE)?;

        let region_bytes = boot_info.memory_region_count * size_of::<MemoryRegion>() as u64;
        for (address, byte_length) in [
            ((&raw const *boot_info).addr() as u64, size_of::<BootInfo>() as u64),
            (boot_info.memory_regions, region_bytes),
        ] {
            space.check_unmoved(loader_root, address..address + byte_length)?;
        }
        Ok(space)
    }

    pub fn root(&self) -> u64 {
        self.tables.root()
    }

    pub fn frames(&mut self) -> &mut FrameAllocator<'static> {
        // SAFETY: only the allocator inside is handed out. This module and its parent free no frames
        // but those behind unmapped pages and those that callers of `free_frame` gave up, and a
        // frame with a table in it is neither.
        unsafe { &mut self.tables.memory_mut().frames }
    }

    pub fn translate(&self, virtual_address: u64) -> Option<u64> {
        self.tables.translate(virtual_address)
    }

    /// Maps device registers for good and returns the address of the first.
    pub fn map_device(&mut self, physical: u64, byte_length: u64) -> Result<u64, MemoryError> {
        if physical.checked_add(byte_length).is_none_or(|end| end > physical_address_limit()) {
            return Err(MemoryError::DeviceRange(physical));
        }
        let place = self.devices.place(self.memory, physical, byte_length)?;
        self.tables.map(&Mapping {
            caching: Caching::Uncached,
            ..small_pages(
                place.first_page,
                place.first_frame,
                place.byte_length,
                Permissions::ReadWrite,
            )
        })?;
        Ok(place.registers)
    }

    /// Maps newly allocated frames with arbitrary contents, writable and not executable. Changes
    /// no mapping if it fails.
    pub fn map_new_pages(&mut self, start: u64, page_count: u64) -> Result<(), MemoryError> {
        if page_count > self.frames().free_count() {
            return Err(MemoryError::OutOfFrames);
        }
        for index in 0..page_count {
            if let Err(error) = self.map_new_page(start + index * PAGE_SIZE) {
                // SAFETY: the loop mapped these pages, and the caller hasn't learned of them yet.
                unsafe { self.unmap_pages(start, index) };
                return Err(error);
            }
        }
        Ok(())
    }

    fn map_new_page(&mut self, virtual_address: u64) -> Result<(), MemoryError> {
        let frame = self.frames().allocate().ok_or(MemoryError::OutOfFrames)?;
        self.tables
            .map(&small_pages(virtual_address, frame, PAGE_SIZE, Permissions::ReadWrite))
            .map_err(|error| {
                self.frames().free(frame);
                error.into()
            })
    }

    /// Unmaps pages and frees the frames behind them.
    ///
    /// # Safety
    /// The pages must come from [`AddressSpace::map_new_pages`], and nothing may use them any
    /// more.
    pub unsafe fn unmap_pages(&mut self, start: u64, page_count: u64) {
        for index in 0..page_count {
            let virtual_address = start + index * PAGE_SIZE;
            // SAFETY: the caller guarantees that the page is unused. The TLB entry is dropped
            // before the frame is freed.
            let frame = match unsafe { self.tables.unmap(virtual_address) } {
                Ok(frame) => frame,
                Err(error) => panic!("can't unmap a kernel page: {error}"),
            };
            mmu::flush_page(virtual_address);
            self.frames().free(frame);
        }
    }

    /// Maps the kernel image where it is and returns the physical range of text and read-only
    /// data.
    fn map_image(&mut self, loader_root: u64) -> Result<Range<u64>, MemoryError> {
        let constants_start = (&raw const __rodata_start).addr() as u64;
        let data_start = (&raw const __data_start).addr() as u64;
        let image_end = ((&raw const __kernel_end).addr() as u64).next_multiple_of(PAGE_SIZE);
        for (range, permissions) in [
            (KERNEL_IMAGE_BASE..constants_start, Permissions::ReadExecute),
            (constants_start..data_start, Permissions::ReadOnly),
            (data_start..image_end, Permissions::ReadWrite),
        ] {
            self.map_in_place(loader_root, range, permissions)?;
        }
        self.contiguous_frames(loader_root, &(KERNEL_IMAGE_BASE..data_start))
    }

    /// Maps pages to the frames that the loader mapped them to.
    fn map_in_place(
        &mut self,
        loader_root: u64,
        range: Range<u64>,
        permissions: Permissions,
    ) -> Result<(), MemoryError> {
        let frames = self.contiguous_frames(loader_root, &range)?;
        let byte_length = range.end - range.start;
        self.tables.map(&small_pages(range.start, frames.start, byte_length, permissions))?;
        Ok(())
    }

    /// The physical range behind whole pages in the loader's address space.
    fn contiguous_frames(
        &self,
        loader_root: u64,
        range: &Range<u64>,
    ) -> Result<Range<u64>, MemoryError> {
        let start = self.translate_by_loader(loader_root, range.start)?;
        for address in range.clone().step_by(PAGE_SIZE as usize) {
            let expected = start + (address - range.start);
            if self.translate_by_loader(loader_root, address)? != expected {
                return Err(MemoryError::NotContiguous(address));
            }
        }
        Ok(start..start + (range.end - range.start))
    }

    /// Checks that data the kernel goes on using has the same frames in both address spaces.
    fn check_unmoved(&self, loader_root: u64, range: Range<u64>) -> Result<(), MemoryError> {
        let first_page = range.start - range.start % PAGE_SIZE;
        for address in (first_page..range.end).step_by(PAGE_SIZE as usize) {
            let expected = self.translate_by_loader(loader_root, address)?;
            if self.translate(address) != Some(expected) {
                return Err(MemoryError::WouldMove(address));
            }
        }
        Ok(())
    }

    fn translate_by_loader(&self, loader_root: u64, address: u64) -> Result<u64, MemoryError> {
        // SAFETY: `build` read `loader_root` from CR3 while the loader's tables were in use. They
        // lie in RAM that isn't usable, so they are intact and inside the direct map.
        unsafe { paging::translate(self.tables.memory(), loader_root, address) }
            .ok_or(MemoryError::NotMappedByLoader(address))
    }
}

/// # Safety
/// As for [`AddressSpace::build`].
unsafe fn create_frame_allocator(
    memory: MemoryMap<'static>,
) -> Result<FrameAllocator<'static>, MemoryError> {
    let location = place_bitmap(memory).ok_or(MemoryError::NoRoomForBitmap)?;
    let word_count = (location.end - location.start) as usize / size_of::<u64>();
    let start = with_exposed_provenance_mut::<u64>(direct_map_address(location.start) as usize);
    // SAFETY: the range is usable memory, which the loader's direct map has writable and the
    // caller guarantees to be unused. The allocator never hands it out. Any bit pattern is a valid
    // `u64`, and the start is page-aligned.
    let bitmap = unsafe { core::slice::from_raw_parts_mut(start, word_count) };
    Ok(FrameAllocator::new(memory, bitmap, location))
}

/// Keeps the framebuffer at the address that the loader gave it, which `handoff::read` checked.
fn framebuffer_mapping(framebuffer: &FramebufferInfo) -> Mapping {
    let offset = framebuffer.virtual_address % PAGE_SIZE;
    // A physical address with another offset stays misaligned here, which `map` rejects.
    let physical_start = framebuffer.physical_address.wrapping_sub(offset);
    let byte_length = (offset + framebuffer.byte_length).next_multiple_of(PAGE_SIZE);
    Mapping {
        caching: Caching::Uncached,
        ..small_pages(
            framebuffer.virtual_address - offset,
            physical_start,
            byte_length,
            Permissions::ReadWrite,
        )
    }
}

const fn small_pages(
    virtual_address: u64,
    physical_address: u64,
    byte_length: u64,
    permissions: Permissions,
) -> Mapping {
    Mapping {
        virtual_address,
        physical_address,
        byte_length,
        permissions,
        caching: Caching::WriteBack,
        page_size: PageSize::Small,
    }
}
