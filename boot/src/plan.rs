//! Lists the mappings that make up the address space the kernel starts in.

use alloc::vec::Vec;
use bootinfo::layout::{
    BOOT_STACK_BOTTOM, BOOT_STACK_SIZE, DIRECT_MAP_BASE, DIRECT_MAP_CAPACITY, FRAMEBUFFER_BASE,
    KERNEL_IMAGE_BASE, PAGE_SIZE,
};
use core::ops::Range;
use elf::Segment;
use paging::{Caching, LARGE_PAGE_SIZE, Mapping, PageSize, Permissions};

/// Where the kernel's segments may lie. The last page of the address space stays unused so that a
/// segment's end never wraps to 0.
pub const KERNEL_IMAGE_RANGE: Range<u64> = KERNEL_IMAGE_BASE..u64::MAX - PAGE_SIZE + 1;

/// Physical locations of everything the kernel needs mapped.
pub struct PhysicalLayout {
    /// Where the first page of [`elf::Image::address_range`] was loaded.
    pub kernel_image: u64,
    pub boot_stack: u64,
    pub framebuffer: Option<Range<u64>>,
    /// Loader code that runs across the switch to the new page tables.
    pub handoff_code: Range<u64>,
}

/// Size of the direct map, or `None` if there is no memory or more than its range can hold.
pub fn direct_map_size(memory_end: u64) -> Option<u64> {
    let size = memory_end.checked_next_multiple_of(LARGE_PAGE_SIZE)?;
    (size > 0 && size <= DIRECT_MAP_CAPACITY).then_some(size)
}

/// Virtual address of the framebuffer's first byte. Its page starts at `FRAMEBUFFER_BASE`.
pub const fn framebuffer_address(physical_address: u64) -> u64 {
    FRAMEBUFFER_BASE + physical_address % PAGE_SIZE
}

/// `segments` are those of the kernel, sorted by address.
pub fn kernel_mappings(
    segments: &[Segment],
    layout: &PhysicalLayout,
    direct_map_size: u64,
) -> Vec<Mapping> {
    let image_start = segments.first().map_or(KERNEL_IMAGE_BASE, |first| first.virtual_address);
    let mut mappings: Vec<Mapping> = segments
        .iter()
        .map(|segment| Mapping {
            virtual_address: segment.virtual_address,
            physical_address: layout.kernel_image + (segment.virtual_address - image_start),
            byte_length: segment.mapped_size(),
            permissions: segment.permissions,
            caching: Caching::WriteBack,
            page_size: PageSize::Small,
        })
        .collect();
    let handoff_code = whole_pages(&layout.handoff_code);
    mappings.extend([
        Mapping {
            virtual_address: BOOT_STACK_BOTTOM,
            physical_address: layout.boot_stack,
            byte_length: BOOT_STACK_SIZE,
            permissions: Permissions::ReadWrite,
            caching: Caching::WriteBack,
            page_size: PageSize::Small,
        },
        Mapping {
            virtual_address: DIRECT_MAP_BASE,
            physical_address: 0,
            byte_length: direct_map_size,
            permissions: Permissions::ReadWrite,
            caching: Caching::WriteBack,
            page_size: PageSize::Large,
        },
        Mapping {
            virtual_address: handoff_code.start,
            physical_address: handoff_code.start,
            byte_length: handoff_code.end - handoff_code.start,
            permissions: Permissions::ReadExecute,
            caching: Caching::WriteBack,
            page_size: PageSize::Small,
        },
    ]);
    mappings.extend(layout.framebuffer.as_ref().map(whole_pages).map(|framebuffer| Mapping {
        virtual_address: FRAMEBUFFER_BASE,
        physical_address: framebuffer.start,
        byte_length: framebuffer.end - framebuffer.start,
        permissions: Permissions::ReadWrite,
        caching: Caching::Uncached,
        page_size: PageSize::Small,
    }));
    mappings
}

const fn whole_pages(bytes: &Range<u64>) -> Range<u64> {
    let start = bytes.start - bytes.start % PAGE_SIZE;
    // Saturating keeps a nonsensical end misaligned, which the page table builder rejects.
    let end = match bytes.end.checked_next_multiple_of(PAGE_SIZE) {
        Some(end) => end,
        None => u64::MAX,
    };
    start..end
}

#[cfg(test)]
mod tests {
    use super::*;
    use bootinfo::layout::KERNEL_STACKS_BASE;

    #[test]
    fn direct_map_covers_memory_in_large_pages() {
        assert_eq!(direct_map_size(0x1ff0_1000), Some(0x2000_0000));
        assert_eq!(direct_map_size(LARGE_PAGE_SIZE), Some(LARGE_PAGE_SIZE));
        assert_eq!(direct_map_size(DIRECT_MAP_CAPACITY), Some(DIRECT_MAP_CAPACITY));
        assert_eq!(direct_map_size(DIRECT_MAP_CAPACITY + 1), None);
        assert_eq!(direct_map_size(0), None);
        assert_eq!(direct_map_size(u64::MAX), None);
    }

    #[test]
    fn plans_every_mapping_with_its_permissions() {
        let segment = |offset, memory_size, permissions| Segment {
            virtual_address: KERNEL_IMAGE_BASE + offset,
            data: &[],
            memory_size,
            permissions,
        };
        let segments = [
            segment(0x1000, 0x10, Permissions::ReadExecute),
            segment(0x4000, 0x1001, Permissions::ReadWrite),
        ];
        let layout = PhysicalLayout {
            kernel_image: 0x50_0000,
            boot_stack: 0x60_0000,
            framebuffer: Some(0x8000_0800..0x8000_1800),
            handoff_code: 0x70_0ff0..0x70_1010,
        };
        let mappings = kernel_mappings(&segments, &layout, 0x1000_0000);

        let summary: Vec<_> = mappings
            .iter()
            .map(|mapping| {
                (
                    mapping.virtual_address,
                    mapping.physical_address,
                    mapping.byte_length,
                    mapping.permissions,
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                (KERNEL_IMAGE_BASE + 0x1000, 0x50_0000, 0x1000, Permissions::ReadExecute),
                (KERNEL_IMAGE_BASE + 0x4000, 0x50_3000, 0x2000, Permissions::ReadWrite),
                (KERNEL_STACKS_BASE + 0x1000, 0x60_0000, 0x2_0000, Permissions::ReadWrite),
                (DIRECT_MAP_BASE, 0, 0x1000_0000, Permissions::ReadWrite),
                (0x70_0000, 0x70_0000, 0x2000, Permissions::ReadExecute),
                (FRAMEBUFFER_BASE, 0x8000_0000, 0x2000, Permissions::ReadWrite),
            ]
        );
        let uncached: Vec<u64> = mappings
            .iter()
            .filter(|mapping| mapping.caching == Caching::Uncached)
            .map(|mapping| mapping.virtual_address)
            .collect();
        assert_eq!(uncached, [FRAMEBUFFER_BASE]);
        assert_eq!(framebuffer_address(0x8000_0800), FRAMEBUFFER_BASE + 0x800);

        let without_screen = PhysicalLayout { framebuffer: None, ..layout };
        let mappings = kernel_mappings(&segments, &without_screen, 0x1000_0000);
        assert_eq!(mappings.len(), summary.len() - 1);
        assert!(mappings.iter().all(|mapping| mapping.caching == Caching::WriteBack));
    }
}
