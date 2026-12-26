//! Checks what the loader passes to the kernel before anything relies on it.

use bootinfo::{BootInfo, BootInfoError, MemoryRegion, layout};
use core::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffError {
    NullPointer,
    MisalignedPointer(u64),
    OutsideDirectMap(u64),
    DirectMapSize(u64),
    FramebufferAddress(u64),
    Contents(BootInfoError),
}

impl fmt::Display for HandoffError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NullPointer => write!(formatter, "pointer is null"),
            Self::MisalignedPointer(address) => {
                write!(formatter, "pointer {address:#x} is misaligned")
            }
            Self::OutsideDirectMap(address) => {
                write!(formatter, "{address:#x} is outside the direct map")
            }
            Self::DirectMapSize(size) => write!(formatter, "direct map size {size:#x} is too big"),
            Self::FramebufferAddress(address) => {
                write!(formatter, "framebuffer address {address:#x} is outside the MMIO range")
            }
            Self::Contents(BootInfoError::Magic(magic)) => {
                write!(formatter, "magic is {magic:#x}, expected {:#x}", bootinfo::MAGIC)
            }
            Self::Contents(BootInfoError::Version(version)) => {
                write!(formatter, "version is {version}, expected {}", bootinfo::VERSION)
            }
            Self::Contents(BootInfoError::Size(size)) => {
                write!(formatter, "size is {size}, expected {}", size_of::<BootInfo>())
            }
            Self::Contents(BootInfoError::MemoryRegions) => {
                write!(formatter, "memory regions are missing or outside the direct map")
            }
            Self::Contents(BootInfoError::Framebuffer) => {
                write!(formatter, "framebuffer description is inconsistent")
            }
        }
    }
}

/// The boot information after all checks. Only [`read`] creates one, and `memory::init` relies on
/// that.
pub struct Handoff {
    pub info: &'static BootInfo,
    pub regions: &'static [MemoryRegion],
}

/// # Safety
/// The direct map must be in place as described in [`bootinfo`], and the memory holding the boot
/// information must never be written again.
pub unsafe fn read(pointer: *const BootInfo) -> Result<Handoff, HandoffError> {
    let address = pointer.expose_provenance() as u64;
    check_address(address)?;
    // SAFETY: the address is non-null, aligned and inside the direct map range. The caller
    // guarantees that the loader placed immutable data there. Every bit pattern is a valid
    // `BootInfo`, so the contents can be checked through the reference.
    let info = unsafe { &*pointer };
    check_contents(address, info)?;
    let first_region =
        core::ptr::with_exposed_provenance::<MemoryRegion>(info.memory_regions as usize);
    // SAFETY: `check_contents` confirmed that the array is non-empty, aligned and entirely inside
    // the direct map, whose size is far below `isize::MAX`. The caller guarantees that it is
    // immutable, and every bit pattern is a valid `MemoryRegion`.
    let regions =
        unsafe { core::slice::from_raw_parts(first_region, info.memory_region_count as usize) };
    Ok(Handoff { info, regions })
}

fn check_address(address: u64) -> Result<(), HandoffError> {
    if address == 0 {
        return Err(HandoffError::NullPointer);
    }
    if !address.is_multiple_of(align_of::<BootInfo>() as u64) {
        return Err(HandoffError::MisalignedPointer(address));
    }
    check_inside_direct_map(address, layout::DIRECT_MAP_CAPACITY)
}

fn check_contents(address: u64, info: &BootInfo) -> Result<(), HandoffError> {
    info.validate().map_err(HandoffError::Contents)?;
    if info.direct_map_size > layout::DIRECT_MAP_CAPACITY {
        return Err(HandoffError::DirectMapSize(info.direct_map_size));
    }
    check_inside_direct_map(address, info.direct_map_size)?;

    let Some(framebuffer) = info.screen() else {
        return Ok(());
    };
    let mmio_range = layout::FRAMEBUFFER_BASE..layout::KERNEL_IMAGE_BASE;
    let end = framebuffer.virtual_address.checked_add(framebuffer.byte_length);
    if !mmio_range.contains(&framebuffer.virtual_address)
        || end.is_none_or(|end| end > mmio_range.end)
    {
        return Err(HandoffError::FramebufferAddress(framebuffer.virtual_address));
    }
    Ok(())
}

/// Checks that a whole `BootInfo` at `address` lies in the first `size` bytes of the direct map.
fn check_inside_direct_map(address: u64, size: u64) -> Result<(), HandoffError> {
    let end = address
        .checked_sub(layout::DIRECT_MAP_BASE)
        .and_then(|offset| offset.checked_add(size_of::<BootInfo>() as u64));
    match end {
        Some(end) if end <= size => Ok(()),
        _ => Err(HandoffError::OutsideDirectMap(address)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bootinfo::{FramebufferInfo, PixelFormat};

    const ADDRESS: u64 = layout::DIRECT_MAP_BASE + 0x2000;

    fn valid() -> BootInfo {
        BootInfo {
            magic: bootinfo::MAGIC,
            version: bootinfo::VERSION,
            size: size_of::<BootInfo>() as u32,
            memory_regions: layout::DIRECT_MAP_BASE + 0x1000,
            memory_region_count: 4,
            direct_map_size: 0x20_0000,
            rsdp_address: 0,
            framebuffer: FramebufferInfo::new(
                0x8000_0000,
                layout::FRAMEBUFFER_BASE,
                800 * 600 * 4,
                (800, 600, 800),
                PixelFormat::Rgbx,
            ),
        }
    }

    #[test]
    fn pointers_are_checked_before_use() {
        let last = layout::KERNEL_HEAP_BASE - size_of::<BootInfo>() as u64;
        assert_eq!(check_address(ADDRESS), Ok(()));
        assert_eq!(check_address(last), Ok(()));
        assert_eq!(check_address(0), Err(HandoffError::NullPointer));
        assert_eq!(check_address(ADDRESS + 4), Err(HandoffError::MisalignedPointer(ADDRESS + 4)));
        for outside in [0x1000, layout::DIRECT_MAP_BASE - 8, last + 8, u64::MAX - 7] {
            assert_eq!(check_address(outside), Err(HandoffError::OutsideDirectMap(outside)));
        }
    }

    #[test]
    fn a_consistent_handoff_is_accepted() {
        assert_eq!(check_contents(ADDRESS, &valid()), Ok(()));
    }

    #[test]
    fn contents_are_validated() {
        let info = BootInfo { magic: 5, ..valid() };
        let error = check_contents(ADDRESS, &info).unwrap_err();
        assert_eq!(error, HandoffError::Contents(BootInfoError::Magic(5)));
        assert_eq!(error.to_string(), "magic is 0x5, expected 0x4942574f5252414d");
    }

    #[test]
    fn the_direct_map_must_fit_its_range_and_hold_the_boot_info() {
        let too_big = layout::DIRECT_MAP_CAPACITY + 1;
        let info = BootInfo { direct_map_size: too_big, ..valid() };
        assert_eq!(check_contents(ADDRESS, &info), Err(HandoffError::DirectMapSize(too_big)));

        let info = BootInfo { direct_map_size: 0x2000, ..valid() };
        assert_eq!(check_contents(ADDRESS, &info), Err(HandoffError::OutsideDirectMap(ADDRESS)));
    }

    #[test]
    fn a_machine_without_a_screen_is_accepted() {
        let info = BootInfo { framebuffer: FramebufferInfo::ABSENT, ..valid() };
        assert_eq!(check_contents(ADDRESS, &info), Ok(()));
    }

    #[test]
    fn the_framebuffer_must_lie_in_the_mmio_range() {
        for address in [0x8000_0000, layout::KERNEL_IMAGE_BASE - 4096, layout::KERNEL_IMAGE_BASE] {
            let mut info = valid();
            info.framebuffer.virtual_address = address;
            let expected = Err(HandoffError::FramebufferAddress(address));
            assert_eq!(check_contents(ADDRESS, &info), expected);
        }
    }
}
