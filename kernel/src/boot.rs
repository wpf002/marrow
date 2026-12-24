//! The boot sequence, from the loader's jump to the idle loop.

use crate::handoff::{self, Handoff};
use crate::log;
#[cfg(not(feature = "guest-tests"))]
use crate::log::Level;
use crate::{arch, error, info, memory_summary};
use bootinfo::{BootInfo, FramebufferInfo, MemoryRegion};

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// # Safety
/// Must be called once, by the entry point, in the machine state described in [`bootinfo`].
pub unsafe fn run(boot_info: *const BootInfo) -> ! {
    arch::init();
    let serial = log::attach_serial();
    info!("MarrowOS {VERSION}");

    // SAFETY: the caller guarantees the direct map, and nothing writes to loader memory.
    let Handoff { info, regions } = match unsafe { handoff::read(boot_info) } {
        Ok(handoff) => handoff,
        Err(error) => {
            error!("invalid boot information: {error}");
            arch::halt_forever();
        }
    };

    // SAFETY: the loader mapped the framebuffer at the address in `info`, which the handoff checks
    // placed in the MMIO range. Nothing else uses that memory.
    if let Err(error) = unsafe { log::attach_screen(&info.framebuffer) } {
        error!("no screen output: {error:?}");
    }
    log::write_to_screen(format_args!("MarrowOS {VERSION}"));
    if serial.is_err() {
        error!("no serial output: COM1 not found");
    }

    report_framebuffer(&info.framebuffer);
    report_memory(regions);
    match info.rsdp_address {
        0 => error!("firmware reported no ACPI root pointer"),
        address => info!("ACPI root pointer at {address:#x}"),
    }

    finish()
}

#[cfg(feature = "guest-tests")]
fn finish() -> ! {
    crate::guest_tests::run()
}

#[cfg(not(feature = "guest-tests"))]
fn finish() -> ! {
    log::write_to_screen(format_args!("Boot Complete"));
    log::write_to_serial(Level::Info, format_args!("boot complete"));
    arch::halt_forever()
}

fn report_framebuffer(framebuffer: &FramebufferInfo) {
    let FramebufferInfo { width, height, stride, physical_address, .. } = framebuffer;
    info!("framebuffer {width}x{height}, stride {stride}, at {physical_address:#x}");
}

fn report_memory(regions: &[MemoryRegion]) {
    let usable = memory_summary::usable_mib(regions);
    info!("memory {usable} MiB usable, {} regions", regions.len());
    for (index, region) in memory_summary::unknown_regions(regions) {
        error!(
            "memory region {index} at {:#x}, {} pages, has an unknown kind",
            region.start, region.page_count
        );
    }
}
