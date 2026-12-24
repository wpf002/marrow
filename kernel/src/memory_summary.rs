//! Figures for the boot log, taken from the loader's memory map.

use bootinfo::{MemoryRegion, RegionKind, layout::PAGE_SIZE};

const PAGES_PER_MIB: u64 = 1024 * 1024 / PAGE_SIZE;

/// Usable memory in MiB, rounded down.
pub fn usable_mib(regions: &[MemoryRegion]) -> u64 {
    let pages = regions
        .iter()
        .filter(|region| region.kind() == Some(RegionKind::Usable))
        .fold(0_u64, |total, region| total.saturating_add(region.page_count));
    pages / PAGES_PER_MIB
}

/// The regions whose kind the kernel doesn't know, with their index in the map.
pub fn unknown_regions(regions: &[MemoryRegion]) -> impl Iterator<Item = (usize, &MemoryRegion)> {
    regions.iter().enumerate().filter(|(_, region)| region.kind().is_none())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `bootinfo` can't construct an unknown kind, so this writes the raw layout.
    fn region_with_unknown_kind(start: u64) -> MemoryRegion {
        const UNKNOWN_KIND: u64 = 99;
        // SAFETY: `MemoryRegion` is `repr(C)` with two u64 and two u32 fields. It has the same
        // size as this array and no invalid bit patterns.
        unsafe { core::mem::transmute([start, 1, UNKNOWN_KIND]) }
    }

    #[test]
    fn only_usable_pages_count() {
        let regions = [
            MemoryRegion::new(0, 300, RegionKind::Usable),
            MemoryRegion::new(0x20_0000, 4096, RegionKind::Reserved),
            MemoryRegion::new(0x200_0000, 4096, RegionKind::Loader),
            MemoryRegion::new(0x400_0000, 467, RegionKind::Usable),
        ];
        assert_eq!(usable_mib(&regions), 2);
        assert_eq!(usable_mib(&regions[..1]), 1);
    }

    #[test]
    fn absurd_page_counts_saturate() {
        let regions = [MemoryRegion::new(0, u64::MAX, RegionKind::Usable); 2];
        assert_eq!(usable_mib(&regions), u64::MAX / 256);
    }

    #[test]
    fn unknown_kinds_are_found_and_not_counted_as_usable() {
        let regions = [
            MemoryRegion::new(0, 256, RegionKind::Usable),
            region_with_unknown_kind(0x10_0000),
            MemoryRegion::new(0x20_0000, 1, RegionKind::AcpiNvs),
        ];
        let unknown: Vec<_> = unknown_regions(&regions).map(|(i, r)| (i, r.start)).collect();
        assert_eq!(unknown, [(1, 0x10_0000)]);
        assert_eq!(usable_mib(&regions), 1);
    }
}
