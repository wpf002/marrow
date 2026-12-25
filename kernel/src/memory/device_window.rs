//! Hands out kernel addresses for device registers. None is ever given back.

use super::MemoryError;
use super::memory_map::MemoryMap;
use bootinfo::layout::{KERNEL_IMAGE_BASE, PAGE_SIZE};

/// The part of the address space between the framebuffer and the kernel image.
pub struct DeviceWindow {
    /// Page-aligned, with an unmapped page before it.
    next: u64,
}

/// Where to map whole pages, and where the registers start in them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub first_page: u64,
    pub first_frame: u64,
    pub byte_length: u64,
    pub registers: u64,
}

impl DeviceWindow {
    /// `framebuffer_end` must be page-aligned.
    pub const fn after(framebuffer_end: u64) -> Self {
        Self { next: framebuffer_end + PAGE_SIZE }
    }

    /// Reserves addresses for `byte_length` bytes at `physical`, which must not be RAM.
    pub fn place(
        &mut self,
        memory: MemoryMap,
        physical: u64,
        byte_length: u64,
    ) -> Result<Place, MemoryError> {
        let refused = MemoryError::DeviceRange(physical);
        if byte_length == 0 {
            return Err(refused);
        }
        let offset = physical % PAGE_SIZE;
        let first_frame = physical - offset;
        let end = physical
            .checked_add(byte_length)
            .and_then(|end| end.checked_next_multiple_of(PAGE_SIZE))
            .ok_or(refused)?;
        if memory.overlaps_memory(&(first_frame..end)) {
            return Err(refused);
        }
        let byte_length = end - first_frame;
        let first_page = self.next;
        self.next = first_page
            .checked_add(byte_length)
            .and_then(|end| end.checked_add(PAGE_SIZE))
            .filter(|next| *next <= KERNEL_IMAGE_BASE)
            .ok_or(MemoryError::OutOfDeviceSpace)?;
        Ok(Place { first_page, first_frame, byte_length, registers: first_page + offset })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bootinfo::layout::FRAMEBUFFER_BASE;
    use bootinfo::{MemoryRegion, RegionKind};

    const APIC: u64 = 0xfee0_0000;

    fn place(window: &mut DeviceWindow, physical: u64, length: u64) -> Result<Place, MemoryError> {
        let regions = [
            MemoryRegion::new(0x10_0000, 16, RegionKind::Usable),
            MemoryRegion::new(APIC, 1, RegionKind::Reserved),
        ];
        window.place(MemoryMap::new(&regions, 1 << 30).unwrap(), physical, length)
    }

    #[test]
    fn an_unmapped_page_follows_the_framebuffer_and_every_device() {
        let mut window = DeviceWindow::after(FRAMEBUFFER_BASE + 0x3000);
        let first = Place {
            first_page: FRAMEBUFFER_BASE + 0x4000,
            first_frame: APIC,
            byte_length: 0x1000,
            registers: FRAMEBUFFER_BASE + 0x4000,
        };
        assert_eq!(place(&mut window, APIC, 0x400), Ok(first));
        let second = Place {
            first_page: FRAMEBUFFER_BASE + 0x6000,
            first_frame: 0xfed0_0000,
            byte_length: 0x2000,
            registers: FRAMEBUFFER_BASE + 0x6ff0,
        };
        assert_eq!(place(&mut window, 0xfed0_0ff0, 0x11), Ok(second));
        assert_eq!(place(&mut window, APIC, 1).unwrap().first_page, FRAMEBUFFER_BASE + 0x9000);
    }

    #[test]
    fn bad_ranges_are_refused_and_take_no_addresses() {
        let mut window = DeviceWindow::after(FRAMEBUFFER_BASE);
        let bad = [
            (APIC, 0),
            (APIC, u64::MAX),
            (u64::MAX - 10, 5),
            (0x10_0000, 0x1000),
            (0x10_ffff, 1),
            // Only the rest of the page before and after these holds RAM.
            (0xf_f000, 0x1001),
            (0x11_0000 - 1, 2),
        ];
        for (physical, length) in bad {
            assert_eq!(
                place(&mut window, physical, length),
                Err(MemoryError::DeviceRange(physical)),
                "{physical:#x}"
            );
        }
        let place = place(&mut window, 0x11_0000, 1).unwrap();
        assert_eq!(place.registers, FRAMEBUFFER_BASE + PAGE_SIZE);
    }

    #[test]
    fn the_window_ends_below_the_kernel_image() {
        let mut window = DeviceWindow::after(KERNEL_IMAGE_BASE - 4 * PAGE_SIZE);
        assert_eq!(place(&mut window, APIC, 3 * PAGE_SIZE), Err(MemoryError::OutOfDeviceSpace));
        assert!(place(&mut window, APIC, 2 * PAGE_SIZE).is_ok());
        assert_eq!(place(&mut window, APIC, 1), Err(MemoryError::OutOfDeviceSpace));
    }
}
