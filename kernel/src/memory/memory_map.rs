//! The loader's memory map after the checks that the rest of this module relies on.

use bootinfo::layout::PAGE_SIZE;
use bootinfo::{MemoryRegion, RegionKind};
use core::fmt;
use core::ops::Range;

/// Firmware on real machines writes below 1 MiB even after boot services have ended.
const FIRST_ALLOCATABLE_ADDRESS: u64 = 1 << 20;
/// Physical addresses have at most 52 bits.
const PHYSICAL_ADDRESS_LIMIT: u64 = 1 << 52;

/// Each variant holds the start of the first region that breaks the rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryMapError {
    Misaligned(u64),
    /// Ends past the highest physical address.
    TooLong(u64),
    /// Starts below the end of the region before it.
    OutOfOrder(u64),
    OutsideDirectMap(u64),
}

impl fmt::Display for MemoryMapError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (start, problem) = match self {
            Self::Misaligned(start) => (start, "is not page-aligned"),
            Self::TooLong(start) => (start, "ends past the highest physical address"),
            Self::OutOfOrder(start) => (start, "overlaps or precedes the region before it"),
            Self::OutsideDirectMap(start) => (start, "is outside the loader's direct map"),
        };
        write!(formatter, "memory region at {start:#x} {problem}")
    }
}

/// Regions that are page-aligned, sorted and free of overlaps, with all RAM inside the loader's
/// direct map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryMap<'a> {
    regions: &'a [MemoryRegion],
}

impl<'a> MemoryMap<'a> {
    pub fn new(regions: &'a [MemoryRegion], direct_map_size: u64) -> Result<Self, MemoryMapError> {
        let mut previous_end = 0;
        for region in regions {
            let start = region.start;
            if !start.is_multiple_of(PAGE_SIZE) {
                return Err(MemoryMapError::Misaligned(start));
            }
            let end = region
                .page_count
                .checked_mul(PAGE_SIZE)
                .and_then(|byte_length| start.checked_add(byte_length))
                .filter(|end| *end <= PHYSICAL_ADDRESS_LIMIT)
                .ok_or(MemoryMapError::TooLong(start))?;
            if start < previous_end {
                return Err(MemoryMapError::OutOfOrder(start));
            }
            if is_memory(region.kind()) && end > direct_map_size {
                return Err(MemoryMapError::OutsideDirectMap(start));
            }
            previous_end = end;
        }
        Ok(Self { regions })
    }

    /// Kind and physical byte range of every region.
    pub fn regions(self) -> impl Iterator<Item = (Option<RegionKind>, Range<u64>)> {
        self.regions.iter().map(|region| (region.kind(), byte_range(region)))
    }

    /// Physical byte ranges the kernel may allocate from.
    pub fn allocatable(self) -> impl Iterator<Item = Range<u64>> {
        self.regions.iter().filter_map(allocatable_part)
    }

    pub fn overlaps_memory(self, range: &Range<u64>) -> bool {
        self.regions
            .iter()
            .filter(|region| is_memory(region.kind()))
            .map(byte_range)
            .any(|memory| memory.start < range.end && range.start < memory.end)
    }

    pub fn is_allocatable(self, address: u64) -> bool {
        let following = self.regions.partition_point(|region| region.start <= address);
        self.regions[..following]
            .last()
            .and_then(allocatable_part)
            .is_some_and(|range| range.contains(&address))
    }
}

/// True if every byte of the range is in RAM, and so in the direct map. The regions must have passed
/// the checks in [`MemoryMap::new`].
pub fn is_all_memory(regions: &[MemoryRegion], range: &Range<u64>) -> bool {
    let mut covered = range.start;
    for memory in regions.iter().filter(|region| is_memory(region.kind())).map(byte_range) {
        if memory.contains(&covered) {
            covered = memory.end;
        }
    }
    !range.is_empty() && covered >= range.end
}

const fn is_memory(kind: Option<RegionKind>) -> bool {
    !matches!(kind, None | Some(RegionKind::Reserved))
}

/// Can't overflow for a region that passed the checks in [`MemoryMap::new`].
const fn byte_range(region: &MemoryRegion) -> Range<u64> {
    region.start..region.start + region.page_count * PAGE_SIZE
}

fn allocatable_part(region: &MemoryRegion) -> Option<Range<u64>> {
    if region.kind() != Some(RegionKind::Usable) {
        return None;
    }
    let Range { start, end } = byte_range(region);
    let range = start.max(FIRST_ALLOCATABLE_ADDRESS)..end;
    (!range.is_empty()).then_some(range)
}

#[cfg(test)]
mod tests {
    use super::*;
    use RegionKind::{AcpiNvs, Loader, Reserved, Usable};

    const MIB: u64 = 1 << 20;
    const DIRECT_MAP_SIZE: u64 = 64 * MIB;

    fn check(regions: &[(u64, u64, RegionKind)]) -> Result<(), MemoryMapError> {
        let regions: Vec<_> = regions
            .iter()
            .map(|&(start, page_count, kind)| MemoryRegion::new(start, page_count, kind))
            .collect();
        MemoryMap::new(&regions, DIRECT_MAP_SIZE).map(|_| ())
    }

    #[test]
    fn accepts_sorted_regions_with_holes_and_reserved_space_above_memory() {
        assert_eq!(check(&[]), Ok(()));
        let regions = [
            (0, 0x9f, Usable),
            (MIB, 256, Loader),
            (2 * MIB, 62 * 256, Usable),
            (1 << 40, 1 << 20, Reserved),
        ];
        assert_eq!(check(&regions), Ok(()));
    }

    #[test]
    fn rejects_regions_that_break_a_rule() {
        let last_page = PHYSICAL_ADDRESS_LIMIT - PAGE_SIZE;
        let cases = [
            (vec![(0x1001, 1, Usable)], MemoryMapError::Misaligned(0x1001)),
            (vec![(0x1000, u64::MAX, Usable)], MemoryMapError::TooLong(0x1000)),
            (vec![(0x1000, u64::MAX / PAGE_SIZE, Reserved)], MemoryMapError::TooLong(0x1000)),
            (vec![(last_page, 2, Reserved)], MemoryMapError::TooLong(last_page)),
            (vec![(0x1000, 2, Usable), (0x2000, 1, Usable)], MemoryMapError::OutOfOrder(0x2000)),
            (vec![(0x5000, 1, Usable), (0x1000, 1, Usable)], MemoryMapError::OutOfOrder(0x1000)),
            (vec![(63 * MIB, 257, Usable)], MemoryMapError::OutsideDirectMap(63 * MIB)),
            (vec![(64 * MIB, 1, AcpiNvs)], MemoryMapError::OutsideDirectMap(64 * MIB)),
        ];
        for (regions, error) in cases {
            assert_eq!(check(&regions), Err(error));
        }
        assert_eq!(check(&[(last_page, 1, Reserved)]), Ok(()));
        assert_eq!(
            MemoryMapError::OutOfOrder(0x2000).to_string(),
            "memory region at 0x2000 overlaps or precedes the region before it"
        );
    }

    #[test]
    fn only_usable_memory_from_one_mib_up_is_allocatable() {
        let regions = [
            MemoryRegion::new(0, 0x80, Usable),
            MemoryRegion::new(0xf_0000, 0x20, Usable),
            MemoryRegion::new(0x11_0000, 1, Loader),
            MemoryRegion::new(0x20_0000, 2, Usable),
        ];
        let map = MemoryMap::new(&regions, DIRECT_MAP_SIZE).unwrap();
        let ranges: Vec<_> = map.allocatable().collect();
        assert_eq!(ranges, [0x10_0000..0x11_0000, 0x20_0000..0x20_2000]);
        for address in [0x10_0000, 0x10_f000, 0x20_0000, 0x20_1fff] {
            assert!(map.is_allocatable(address), "{address:#x}");
        }
        for address in [0, 0x1000, 0xf_f000, 0x11_0000, 0x11_1000, 0x20_2000, u64::MAX] {
            assert!(!map.is_allocatable(address), "{address:#x}");
        }
    }

    #[test]
    fn ranges_are_compared_with_all_kinds_of_ram() {
        let regions = [
            MemoryRegion::new(0x1000, 2, Usable),
            MemoryRegion::new(0x3000, 1, AcpiNvs),
            MemoryRegion::new(0x4000, 1, Reserved),
            MemoryRegion::new(0x6000, 1, Loader),
        ];
        let map = MemoryMap::new(&regions, DIRECT_MAP_SIZE).unwrap();
        // Range, whether all of it is RAM, whether any of it is.
        let cases = [
            (0x1000..0x4000, true, true),
            (0x2fff..0x3001, true, true),
            (0x6fff..0x7000, true, true),
            (0xfff..0x1001, false, true),
            (0x3fff..0x4001, false, true),
            (0x3000..0x7000, false, true),
            (0x4000..0x6000, false, false),
            (0x7000..0x8000, false, false),
            (0x0..0x1000, false, false),
        ];
        for (range, all, any) in cases {
            assert_eq!(is_all_memory(&regions, &range), all, "{range:x?}");
            assert_eq!(map.overlaps_memory(&range), any, "{range:x?}");
        }
        assert!(!is_all_memory(&regions, &(0x1000..0x1000)));
    }
}
