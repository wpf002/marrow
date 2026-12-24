//! Plans the kernel's direct map: RAM only, and nothing writable that the kernel executes or
//! treats as constant.

use super::memory_map::MemoryMap;
use bootinfo::RegionKind;
use bootinfo::layout::DIRECT_MAP_BASE;
use core::ops::Range;
use paging::{Caching, LARGE_PAGE_SIZE, Mapping, PageSize, Permissions};

/// Physically contiguous memory with one set of permissions.
#[derive(Clone)]
struct Run {
    bytes: Range<u64>,
    permissions: Permissions,
}

/// Calls `map` for every mapping of the direct map in ascending order. `constant_image` is the
/// physical range of the kernel's text and read-only data, which stay read-only here as well.
pub fn for_each_mapping<Error>(
    memory: MemoryMap,
    constant_image: &Range<u64>,
    mut map: impl FnMut(&Mapping) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut pending: Option<Run> = None;
    for (kind, bytes) in memory.regions() {
        let Some(permissions) = region_permissions(kind) else { continue };
        for run in split_around(bytes, permissions, constant_image) {
            match &mut pending {
                Some(last)
                    if last.bytes.end == run.bytes.start && last.permissions == run.permissions =>
                {
                    last.bytes.end = run.bytes.end;
                }
                _ => {
                    if let Some(complete) = pending.replace(run) {
                        map_run(&complete, &mut map)?;
                    }
                }
            }
        }
    }
    pending.map_or(Ok(()), |last| map_run(&last, &mut map))
}

const fn region_permissions(kind: Option<RegionKind>) -> Option<Permissions> {
    match kind {
        Some(RegionKind::Usable | RegionKind::Loader) => Some(Permissions::ReadWrite),
        Some(RegionKind::AcpiReclaimable | RegionKind::AcpiNvs) => Some(Permissions::ReadOnly),
        Some(RegionKind::Reserved) | None => None,
    }
}

/// Cuts `bytes` where `constant_image` starts and ends and leaves out empty parts.
fn split_around(
    bytes: Range<u64>,
    permissions: Permissions,
    constant_image: &Range<u64>,
) -> impl Iterator<Item = Run> {
    let first_cut = constant_image.start.clamp(bytes.start, bytes.end);
    let second_cut = constant_image.end.clamp(first_cut, bytes.end);
    [
        Run { bytes: bytes.start..first_cut, permissions },
        Run { bytes: first_cut..second_cut, permissions: Permissions::ReadOnly },
        Run { bytes: second_cut..bytes.end, permissions },
    ]
    .into_iter()
    .filter(|run| !run.bytes.is_empty())
}

/// Uses 2 MiB pages for the aligned middle of the run and 4 KiB pages for the rest.
fn map_run<Error>(
    run: &Run,
    map: &mut impl FnMut(&Mapping) -> Result<(), Error>,
) -> Result<(), Error> {
    let Range { start, end } = run.bytes;
    let large_start = start.next_multiple_of(LARGE_PAGE_SIZE).min(end);
    let large_end = (end - end % LARGE_PAGE_SIZE).max(large_start);
    let parts = [
        (start..large_start, PageSize::Small),
        (large_start..large_end, PageSize::Large),
        (large_end..end, PageSize::Small),
    ];
    for (bytes, page_size) in parts.into_iter().filter(|(bytes, _)| !bytes.is_empty()) {
        map(&Mapping {
            virtual_address: DIRECT_MAP_BASE + bytes.start,
            physical_address: bytes.start,
            byte_length: bytes.end - bytes.start,
            permissions: run.permissions,
            caching: Caching::WriteBack,
            page_size,
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use Permissions::{ReadOnly, ReadWrite};
    use RegionKind::{AcpiNvs, AcpiReclaimable, Loader, Reserved, Usable};
    use bootinfo::MemoryRegion;
    use bootinfo::layout::PAGE_SIZE;

    const MIB: u64 = 1 << 20;
    const NOWHERE: Range<u64> = 0..0;

    /// Start and length in KiB, permissions and page size of every mapping.
    fn plan(
        regions: &[(u64, u64, RegionKind)],
        constant_image: Range<u64>,
    ) -> Vec<(u64, u64, Permissions, PageSize)> {
        let regions: Vec<_> = regions
            .iter()
            .map(|&(start, end, kind)| MemoryRegion::new(start, (end - start) / PAGE_SIZE, kind))
            .collect();
        let mut summary = Vec::new();
        let memory = MemoryMap::new(&regions, 1 << 40).unwrap();
        for_each_mapping(memory, &constant_image, |mapping| {
            assert_eq!(mapping.virtual_address, DIRECT_MAP_BASE + mapping.physical_address);
            assert_eq!(mapping.caching, Caching::WriteBack);
            let Mapping { physical_address, byte_length, permissions, page_size, .. } = *mapping;
            summary.push((physical_address >> 10, byte_length >> 10, permissions, page_size));
            Ok::<(), ()>(())
        })
        .unwrap();
        summary
    }

    #[test]
    fn maps_each_kind_with_its_permissions_and_skips_reserved_memory() {
        let regions = [
            (0, 0xa_0000, Usable),
            (0xf_0000, MIB, Reserved),
            (MIB, MIB + 0x4000, AcpiReclaimable),
            (MIB + 0x4000, MIB + 0x6000, AcpiNvs),
            (MIB + 0x6000, MIB + 0x8000, Loader),
        ];
        assert_eq!(
            plan(&regions, NOWHERE),
            [
                (0, 640, ReadWrite, PageSize::Small),
                (1024, 24, ReadOnly, PageSize::Small),
                (1048, 8, ReadWrite, PageSize::Small),
            ]
        );
    }

    #[test]
    fn neighbouring_regions_share_large_pages() {
        let regions =
            [(MIB, 3 * MIB, Usable), (3 * MIB, 5 * MIB, Loader), (5 * MIB, 9 * MIB, Usable)];
        assert_eq!(
            plan(&regions, NOWHERE),
            [
                (1024, 1024, ReadWrite, PageSize::Small),
                (2048, 6144, ReadWrite, PageSize::Large),
                (8192, 1024, ReadWrite, PageSize::Small),
            ]
        );
    }

    #[test]
    fn the_constant_part_of_the_kernel_is_read_only() {
        let regions = [(2 * MIB, 5 * MIB, Usable), (5 * MIB, 8 * MIB, Loader)];
        let image = 5 * MIB - 0x2000..5 * MIB + 0x3000;
        assert_eq!(
            plan(&regions, image),
            [
                (2048, 2048, ReadWrite, PageSize::Large),
                (4096, 1016, ReadWrite, PageSize::Small),
                (5112, 20, ReadOnly, PageSize::Small),
                (5132, 1012, ReadWrite, PageSize::Small),
                (6144, 2048, ReadWrite, PageSize::Large),
            ]
        );
    }

    #[test]
    fn the_first_error_ends_the_plan() {
        let regions = [MemoryRegion::new(MIB, 1024, Usable)];
        let memory = MemoryMap::new(&regions, 1 << 40).unwrap();
        let mut calls = 0;
        let result = for_each_mapping(memory, &NOWHERE, |_| {
            calls += 1;
            Err("full")
        });
        assert_eq!((result, calls), (Err("full"), 1));
    }
}
