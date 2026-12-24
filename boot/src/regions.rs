//! Turns the firmware memory map into the sorted region list the kernel receives.

use bootinfo::layout::PAGE_SIZE;
use bootinfo::{MemoryRegion, RegionKind};
use core::fmt;
use core::ops::Range;
use uefi::boot::MemoryType;
use uefi::mem::memory_map::MemoryDescriptor;

/// Physical addresses have at most 52 bits. Clamping to this keeps later arithmetic in range
/// whatever a firmware descriptor claims.
const FRAME_LIMIT: u64 = (1 << 52) / PAGE_SIZE;

/// States what a range of page frames is used for. Claims may overlap; see [`build_regions`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claim {
    /// Physical page numbers.
    pub frames: Range<u64>,
    pub kind: RegionKind,
}

impl Claim {
    /// Covers every page touched by `byte_length` bytes at `physical_address`.
    pub fn from_bytes(physical_address: u64, byte_length: u64, kind: RegionKind) -> Self {
        let end = physical_address.saturating_add(byte_length).div_ceil(PAGE_SIZE);
        Self::clamped(physical_address / PAGE_SIZE, end, kind)
    }

    pub fn from_descriptor(descriptor: &MemoryDescriptor) -> Self {
        let start = descriptor.phys_start / PAGE_SIZE;
        let end = start.saturating_add(descriptor.page_count);
        Self::clamped(start, end, region_kind(descriptor.ty))
    }

    fn clamped(start: u64, end: u64, kind: RegionKind) -> Self {
        Self { frames: start.min(FRAME_LIMIT)..end.min(FRAME_LIMIT), kind }
    }
}

/// The kind of a firmware memory type once boot services are gone. Loader allocations count as
/// usable here; the ones that must survive are claimed separately as [`RegionKind::Loader`].
fn region_kind(memory_type: MemoryType) -> RegionKind {
    match memory_type {
        MemoryType::CONVENTIONAL
        | MemoryType::LOADER_CODE
        | MemoryType::LOADER_DATA
        | MemoryType::BOOT_SERVICES_CODE
        | MemoryType::BOOT_SERVICES_DATA => RegionKind::Usable,
        MemoryType::ACPI_RECLAIM => RegionKind::AcpiReclaimable,
        MemoryType::ACPI_NON_VOLATILE => RegionKind::AcpiNvs,
        _ => RegionKind::Reserved,
    }
}

/// End address of the highest RAM the firmware reports. Reserved and MMIO ranges don't count,
/// since some firmware reports them far above the last byte of RAM.
pub fn physical_memory_end<'a>(descriptors: impl Iterator<Item = &'a MemoryDescriptor>) -> u64 {
    descriptors
        .filter(|descriptor| {
            region_kind(descriptor.ty) != RegionKind::Reserved
                || descriptor.ty == MemoryType::RUNTIME_SERVICES_CODE
                || descriptor.ty == MemoryType::RUNTIME_SERVICES_DATA
        })
        .map(|descriptor| Claim::from_descriptor(descriptor).frames.end * PAGE_SIZE)
        .max()
        .unwrap_or(0)
}

/// Output entries that are enough for any `claim_count` claims: they have at most twice as many
/// distinct boundaries, and regions lie between boundaries.
pub const fn region_capacity(claim_count: usize) -> usize {
    claim_count * 2
}

/// The output array has no room for another region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionsFull {
    pub capacity: usize,
}

impl fmt::Display for RegionsFull {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "memory map needs more than the {} reserved regions", self.capacity)
    }
}

/// Writes sorted, merged, non-overlapping regions to `output` and returns how many. Where claims
/// overlap, the one that restricts the kernel most wins.
///
/// Walks from boundary to boundary and rescans the claims at each one. That is quadratic, but it
/// needs no scratch memory, which can't be allocated once boot services are gone.
pub fn build_regions(
    claims: impl Iterator<Item = Claim> + Clone,
    output: &mut [MemoryRegion],
) -> Result<usize, RegionsFull> {
    let boundaries = claims.clone().flat_map(|claim| [claim.frames.start, claim.frames.end]);
    let mut count = 0;
    let mut position = boundaries.clone().min();
    while let Some(start) = position {
        position = boundaries.clone().filter(|boundary| *boundary > start).min();
        let kind = claims
            .clone()
            .filter(|claim| claim.frames.contains(&start))
            .map(|claim| claim.kind)
            .max_by_key(|kind| restriction(*kind));
        if let (Some(end), Some(kind)) = (position, kind) {
            count = append(output, count, start..end, kind)?;
        }
    }
    Ok(count)
}

const fn restriction(kind: RegionKind) -> u8 {
    match kind {
        RegionKind::Usable => 0,
        RegionKind::Loader => 1,
        RegionKind::AcpiReclaimable => 2,
        RegionKind::AcpiNvs => 3,
        RegionKind::Reserved => 4,
    }
}

/// Adds a region after the first `count`, extending the last one if it is adjacent and alike.
fn append(
    output: &mut [MemoryRegion],
    count: usize,
    frames: Range<u64>,
    kind: RegionKind,
) -> Result<usize, RegionsFull> {
    let start = frames.start * PAGE_SIZE;
    let page_count = frames.end - frames.start;
    if let Some(last) = output[..count].last_mut()
        && last.kind() == Some(kind)
        && last.start + last.page_count * PAGE_SIZE == start
    {
        last.page_count += page_count;
        return Ok(count);
    }
    let capacity = output.len();
    let slot = output.get_mut(count).ok_or(RegionsFull { capacity })?;
    *slot = MemoryRegion::new(start, page_count, kind);
    Ok(count + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;
    use uefi::boot::MemoryAttribute;

    fn descriptor(ty: MemoryType, phys_start: u64, page_count: u64) -> MemoryDescriptor {
        MemoryDescriptor {
            ty,
            phys_start,
            virt_start: 0,
            page_count,
            att: MemoryAttribute::empty(),
            ..Default::default()
        }
    }

    fn build(claims: &[Claim]) -> Vec<MemoryRegion> {
        let empty = MemoryRegion::new(0, 0, RegionKind::Reserved);
        let mut output = vec![empty; region_capacity(claims.len())];
        let count = build_regions(claims.iter().cloned(), &mut output).unwrap();
        output.truncate(count);
        output
    }

    fn claim(frames: Range<u64>, kind: RegionKind) -> Claim {
        Claim { frames, kind }
    }

    #[test]
    fn sorts_and_merges_firmware_descriptors() {
        let descriptors = [
            descriptor(MemoryType::CONVENTIONAL, 0x10_0000, 0x100),
            descriptor(MemoryType::ACPI_RECLAIM, 0x20_0000, 2),
            descriptor(MemoryType::BOOT_SERVICES_CODE, 0x1000, 1),
            descriptor(MemoryType::BOOT_SERVICES_DATA, 0x2000, 3),
            descriptor(MemoryType::ACPI_NON_VOLATILE, 0x20_2000, 1),
            descriptor(MemoryType::LOADER_DATA, 0x5000, 0),
        ];
        let claims: Vec<Claim> = descriptors.iter().map(Claim::from_descriptor).collect();
        assert_eq!(
            build(&claims),
            [
                MemoryRegion::new(0x1000, 4, RegionKind::Usable),
                MemoryRegion::new(0x10_0000, 0x100, RegionKind::Usable),
                MemoryRegion::new(0x20_0000, 2, RegionKind::AcpiReclaimable),
                MemoryRegion::new(0x20_2000, 1, RegionKind::AcpiNvs),
            ]
        );
    }

    #[test]
    fn carves_loader_memory_out_of_usable_memory() {
        let claims = [
            claim(10..100, RegionKind::Usable),
            claim(20..30, RegionKind::Loader),
            claim(30..32, RegionKind::Loader),
            claim(99..100, RegionKind::Loader),
        ];
        assert_eq!(
            build(&claims),
            [
                MemoryRegion::new(10 * PAGE_SIZE, 10, RegionKind::Usable),
                MemoryRegion::new(20 * PAGE_SIZE, 12, RegionKind::Loader),
                MemoryRegion::new(32 * PAGE_SIZE, 67, RegionKind::Usable),
                MemoryRegion::new(99 * PAGE_SIZE, 1, RegionKind::Loader),
            ]
        );
    }

    #[test]
    fn overlapping_descriptors_resolve_to_the_strictest_kind() {
        let claims = [
            claim(0..10, RegionKind::Usable),
            claim(5..15, RegionKind::Reserved),
            claim(8..9, RegionKind::Loader),
        ];
        assert_eq!(
            build(&claims),
            [
                MemoryRegion::new(0, 5, RegionKind::Usable),
                MemoryRegion::new(5 * PAGE_SIZE, 10, RegionKind::Reserved),
            ]
        );
    }

    #[test]
    fn types_the_kernel_must_not_touch_are_reserved() {
        let reserved = [
            MemoryType::RESERVED,
            MemoryType::RUNTIME_SERVICES_CODE,
            MemoryType::RUNTIME_SERVICES_DATA,
            MemoryType::UNUSABLE,
            MemoryType::MMIO,
            MemoryType::MMIO_PORT_SPACE,
            MemoryType::PAL_CODE,
            MemoryType::PERSISTENT_MEMORY,
            MemoryType::UNACCEPTED,
            MemoryType(0x7000_0001),
            MemoryType(0x8000_0001),
        ];
        for memory_type in reserved {
            assert_eq!(region_kind(memory_type), RegionKind::Reserved, "{memory_type:?}");
        }
    }

    #[test]
    fn reports_a_full_output_array() {
        let claims = [claim(0..1, RegionKind::Usable), claim(2..3, RegionKind::Usable)];
        let mut output = [MemoryRegion::new(0, 0, RegionKind::Reserved); 1];
        assert_eq!(
            build_regions(claims.iter().cloned(), &mut output),
            Err(RegionsFull { capacity: 1 })
        );
    }

    #[test]
    fn worst_case_overlap_fits_the_advertised_capacity() {
        let claims: Vec<Claim> = (0..8)
            .map(|index| {
                let kind = if index % 2 == 0 { RegionKind::Usable } else { RegionKind::Loader };
                claim(index * 10..200 - index * 10, kind)
            })
            .collect();
        assert!(build(&claims).len() <= region_capacity(claims.len()));
    }

    #[test]
    fn absurd_descriptors_are_clamped() {
        let huge = descriptor(MemoryType::RESERVED, 0xffff_ffff_ffff_f000, u64::MAX);
        assert!(Claim::from_descriptor(&huge).frames.is_empty());
        let long = Claim::from_descriptor(&descriptor(MemoryType::RESERVED, 0x1000, u64::MAX));
        assert_eq!(long.frames, 1..FRAME_LIMIT);
    }

    #[test]
    fn byte_ranges_claim_every_page_they_touch() {
        let kind = RegionKind::Loader;
        assert_eq!(Claim::from_bytes(0x1ff0, 0x20, kind).frames, 1..3);
        assert_eq!(Claim::from_bytes(0x3000, 0x1000, kind).frames, 3..4);
    }

    #[test]
    fn memory_end_ignores_reserved_ranges_above_ram() {
        let descriptors = [
            descriptor(MemoryType::CONVENTIONAL, 0x1_0000_0000, 0x100),
            descriptor(MemoryType::RUNTIME_SERVICES_DATA, 0x1_0010_0000, 1),
            descriptor(MemoryType::RESERVED, 0xfd_0000_0000, 0x1000),
            descriptor(MemoryType::MMIO, 0xe000_0000, 0x1000),
        ];
        assert_eq!(physical_memory_end(descriptors.iter()), 0x1_0010_1000);
        assert_eq!(physical_memory_end([].iter()), 0);
    }
}
