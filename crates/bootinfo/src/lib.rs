//! The contract between the UEFI loader and the kernel.
//!
//! At kernel entry:
//! - the entry point is called as `extern "sysv64" fn(*const BootInfo) -> !`
//! - interrupts are disabled and the direction flag is clear
//! - `EFER.NXE` and `CR0.WP` are set
//! - CR3 holds page tables built by the loader, with the kernel image, its stack, the direct map
//!   and the framebuffer mapped at the addresses in [`layout`], none of them both writable and
//!   executable
//! - the direct map covers every address below `direct_map_size`, including holes, device memory
//!   and a writable alias of the kernel image, until the kernel builds its own tables
//! - the firmware's GDT and IDT are still loaded but unmapped, and may lie in usable memory, so
//!   the kernel must load its own before it allocates frames. Any earlier exception triple-faults
//! - the loader's own code may still be identity mapped in the lower half
//! - `BootInfo` and the region array are reached through the direct map and lie in memory
//!   reported as [`RegionKind::Loader`]
#![no_std]

/// Fixed virtual addresses shared by the loader and the kernel.
pub mod layout {
    pub const PAGE_SIZE: u64 = 4096;
    pub const DIRECT_MAP_BASE: u64 = 0xffff_8000_0000_0000;
    pub const KERNEL_HEAP_BASE: u64 = 0xffff_c000_0000_0000;
    /// Bytes of physical memory that fit between the direct map's base and the heap.
    pub const DIRECT_MAP_CAPACITY: u64 = KERNEL_HEAP_BASE - DIRECT_MAP_BASE;
    pub const KERNEL_STACKS_BASE: u64 = 0xffff_d000_0000_0000;
    /// The page at `KERNEL_STACKS_BASE` is the boot stack's unmapped guard page.
    pub const BOOT_STACK_BOTTOM: u64 = KERNEL_STACKS_BASE + PAGE_SIZE;
    pub const BOOT_STACK_SIZE: u64 = 128 * 1024;
    pub const BOOT_STACK_TOP: u64 = BOOT_STACK_BOTTOM + BOOT_STACK_SIZE;
    pub const FRAMEBUFFER_BASE: u64 = 0xffff_e000_0000_0000;
    pub const KERNEL_IMAGE_BASE: u64 = 0xffff_ffff_8000_0000;
}

pub const MAGIC: u64 = u64::from_le_bytes(*b"MARROWBI");
pub const VERSION: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionKind {
    /// Free for the kernel to allocate.
    Usable,
    /// Never touch.
    Reserved,
    /// Holds ACPI tables. Usable once they have been parsed.
    AcpiReclaimable,
    AcpiNvs,
    /// Holds the kernel image, boot stack, boot page tables or `BootInfo`.
    Loader,
}

/// Memory region as it crosses the boundary. `kind` stays a raw integer so that an unexpected
/// value is an error the kernel can report instead of an invalid enum.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryRegion {
    /// Page-aligned physical address.
    pub start: u64,
    pub page_count: u64,
    kind: u32,
    reserved: u32,
}

impl MemoryRegion {
    pub const fn new(start: u64, page_count: u64, kind: RegionKind) -> Self {
        let kind = match kind {
            RegionKind::Usable => 1,
            RegionKind::Reserved => 2,
            RegionKind::AcpiReclaimable => 3,
            RegionKind::AcpiNvs => 4,
            RegionKind::Loader => 5,
        };
        Self { start, page_count, kind, reserved: 0 }
    }

    pub const fn kind(&self) -> Option<RegionKind> {
        match self.kind {
            1 => Some(RegionKind::Usable),
            2 => Some(RegionKind::Reserved),
            3 => Some(RegionKind::AcpiReclaimable),
            4 => Some(RegionKind::AcpiNvs),
            5 => Some(RegionKind::Loader),
            _ => None,
        }
    }
}

/// Byte order of a 32-bit pixel, lowest address first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    Rgbx,
    Bgrx,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FramebufferInfo {
    pub physical_address: u64,
    pub virtual_address: u64,
    pub byte_length: u64,
    pub width: u32,
    pub height: u32,
    /// Pixels from the start of one row to the start of the next.
    pub stride: u32,
    pixel_format: u32,
}

impl FramebufferInfo {
    pub const BYTES_PER_PIXEL: u64 = 4;
    /// Stands for a machine without a screen.
    pub const ABSENT: Self = Self {
        physical_address: 0,
        virtual_address: 0,
        byte_length: 0,
        width: 0,
        height: 0,
        stride: 0,
        pixel_format: 0,
    };

    pub const fn new(
        physical_address: u64,
        virtual_address: u64,
        byte_length: u64,
        (width, height, stride): (u32, u32, u32),
        pixel_format: PixelFormat,
    ) -> Self {
        let pixel_format = match pixel_format {
            PixelFormat::Rgbx => 1,
            PixelFormat::Bgrx => 2,
        };
        Self { physical_address, virtual_address, byte_length, width, height, stride, pixel_format }
    }

    pub const fn pixel_format(&self) -> Option<PixelFormat> {
        match self.pixel_format {
            1 => Some(PixelFormat::Rgbx),
            2 => Some(PixelFormat::Bgrx),
            _ => None,
        }
    }

    const fn is_absent(&self) -> bool {
        self.physical_address == 0
            && self.virtual_address == 0
            && self.byte_length == 0
            && self.width == 0
            && self.height == 0
            && self.stride == 0
            && self.pixel_format == 0
    }

    /// True if every visible pixel lies inside `byte_length`.
    pub const fn is_consistent(&self) -> bool {
        self.width > 0
            && self.height > 0
            && self.stride >= self.width
            && self.stride as u64 * self.height as u64 <= self.byte_length / Self::BYTES_PER_PIXEL
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BootInfo {
    pub magic: u64,
    pub version: u32,
    /// `size_of::<BootInfo>()` as compiled into the loader.
    pub size: u32,
    /// Direct-map address of a `MemoryRegion` array, sorted by `start`, without overlaps.
    pub memory_regions: u64,
    pub memory_region_count: u64,
    /// Bytes of physical memory, from address 0, covered by the direct map.
    pub direct_map_size: u64,
    /// Physical address of the ACPI root pointer, or 0 if the firmware reported none.
    pub rsdp_address: u64,
    /// [`FramebufferInfo::ABSENT`] if there is no screen. Read it through [`BootInfo::screen`].
    pub framebuffer: FramebufferInfo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootInfoError {
    Magic(u64),
    Version(u32),
    Size(u32),
    MemoryRegions,
    Framebuffer,
}

impl BootInfo {
    /// Checks the header first, then the fields the kernel depends on.
    pub const fn validate(&self) -> Result<(), BootInfoError> {
        if self.magic != MAGIC {
            return Err(BootInfoError::Magic(self.magic));
        }
        if self.version != VERSION {
            return Err(BootInfoError::Version(self.version));
        }
        if self.size as usize != size_of::<Self>() {
            return Err(BootInfoError::Size(self.size));
        }
        if !self.regions_lie_in_direct_map() {
            return Err(BootInfoError::MemoryRegions);
        }
        if let Some(framebuffer) = self.screen()
            && (!framebuffer.is_consistent() || framebuffer.pixel_format().is_none())
        {
            return Err(BootInfoError::Framebuffer);
        }
        Ok(())
    }

    pub const fn screen(&self) -> Option<&FramebufferInfo> {
        if self.framebuffer.is_absent() { None } else { Some(&self.framebuffer) }
    }

    const fn regions_lie_in_direct_map(&self) -> bool {
        let Some(byte_length) =
            self.memory_region_count.checked_mul(size_of::<MemoryRegion>() as u64)
        else {
            return false;
        };
        let Some(offset) = self.memory_regions.checked_sub(layout::DIRECT_MAP_BASE) else {
            return false;
        };
        let Some(end) = offset.checked_add(byte_length) else {
            return false;
        };
        byte_length > 0
            && offset % align_of::<MemoryRegion>() as u64 == 0
            && end <= self.direct_map_size
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid() -> BootInfo {
        BootInfo {
            magic: MAGIC,
            version: VERSION,
            size: size_of::<BootInfo>() as u32,
            memory_regions: layout::DIRECT_MAP_BASE + 0x1000,
            memory_region_count: 4,
            direct_map_size: 0x20_0000,
            rsdp_address: 0,
            framebuffer: FramebufferInfo::new(
                0x8000_0000,
                layout::FRAMEBUFFER_BASE,
                1024 * 768 * 4,
                (1000, 768, 1024),
                PixelFormat::Bgrx,
            ),
        }
    }

    #[test]
    fn accepts_a_consistent_handoff() {
        assert_eq!(valid().validate(), Ok(()));
    }

    #[test]
    fn rejects_a_wrong_header() {
        assert_eq!(BootInfo { magic: 7, ..valid() }.validate(), Err(BootInfoError::Magic(7)));
        assert_eq!(BootInfo { version: 9, ..valid() }.validate(), Err(BootInfoError::Version(9)));
        assert_eq!(BootInfo { size: 8, ..valid() }.validate(), Err(BootInfoError::Size(8)));
    }

    #[test]
    fn rejects_regions_outside_the_direct_map() {
        let cases = [
            BootInfo { memory_regions: 0x1000, ..valid() },
            BootInfo { memory_regions: layout::DIRECT_MAP_BASE + 1, ..valid() },
            BootInfo { memory_region_count: 0, ..valid() },
            BootInfo { memory_region_count: u64::MAX, ..valid() },
            BootInfo { direct_map_size: 0x1010, ..valid() },
        ];
        for case in cases {
            assert_eq!(case.validate(), Err(BootInfoError::MemoryRegions));
        }
    }

    #[test]
    fn rejects_a_framebuffer_larger_than_its_buffer() {
        let mut info = valid();
        info.framebuffer.byte_length -= 4;
        assert_eq!(info.validate(), Err(BootInfoError::Framebuffer));
        info.framebuffer.byte_length = u64::MAX;
        info.framebuffer.stride = info.framebuffer.width - 1;
        assert_eq!(info.validate(), Err(BootInfoError::Framebuffer));
    }

    #[test]
    fn a_missing_screen_is_valid_but_half_a_description_is_not() {
        assert_eq!(valid().screen(), Some(&valid().framebuffer));
        let mut info = BootInfo { framebuffer: FramebufferInfo::ABSENT, ..valid() };
        assert_eq!(info.validate(), Ok(()));
        assert_eq!(info.screen(), None);
        info.framebuffer.physical_address = 0x8000_0000;
        assert_eq!(info.validate(), Err(BootInfoError::Framebuffer));
    }

    #[test]
    fn kinds_survive_the_raw_encoding() {
        for kind in [
            RegionKind::Usable,
            RegionKind::Reserved,
            RegionKind::AcpiReclaimable,
            RegionKind::AcpiNvs,
            RegionKind::Loader,
        ] {
            assert_eq!(MemoryRegion::new(0, 1, kind).kind(), Some(kind));
        }
        let mut region = MemoryRegion::new(0, 1, RegionKind::Usable);
        region.kind = 0;
        assert_eq!(region.kind(), None);
    }
}
