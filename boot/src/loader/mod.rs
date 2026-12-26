//! The firmware-facing side of the loader.

mod cpu;
mod error;
mod graphics;
mod kernel;
mod memory;
mod serial;

use boot::acpi::find_rsdp;
use boot::plan::{KERNEL_IMAGE_RANGE, PhysicalLayout, direct_map_size, kernel_mappings};
use boot::regions::{Claim, build_regions, physical_memory_end, region_capacity};
use bootinfo::layout::{BOOT_STACK_SIZE, BOOT_STACK_TOP, DIRECT_MAP_BASE};
use bootinfo::{BootInfo, FramebufferInfo, MAGIC, MemoryRegion, RegionKind, VERSION};
use core::fmt::Write;
use core::panic::PanicInfo;
use elf::Image;
use error::LoaderError;
use memory::{allocate_array, loader_claim, physical_address};
use paging::{ContiguousTables, PageTables, Table, table_capacity};
use serial::log;
use uefi::mem::memory_map::MemoryMap;

use uefi::{Status, boot as firmware, entry, system};

/// Descriptors the final memory map may have beyond those counted when space for the regions is
/// reserved. Exceeding it stops the boot with an error.
const DESCRIPTOR_SLACK: usize = 64;
/// Kernel image, boot stack, page tables, handoff code, `BootInfo` and region array.
const HANDOFF_CLAIM_COUNT: usize = 6;

/// Everything the jump into the kernel needs, ready before boot services end.
struct Handoff {
    entry: u64,
    page_table_root: u64,
    boot_info: &'static mut BootInfo,
    regions: &'static mut [MemoryRegion],
    /// Memory the kernel must not treat as free although the firmware map may say so.
    claims_in_use: [Claim; HANDOFF_CLAIM_COUNT],
    framebuffer_claim: Option<Claim>,
}

#[entry]
fn main() -> Status {
    serial::init();
    log!("MarrowOS loader {}", env!("CARGO_PKG_VERSION"));
    match prepare() {
        Ok(handoff) => launch(handoff),
        Err(error) => {
            log!("error: {error}");
            show_on_console(&error);
            Status::LOAD_ERROR
        }
    }
}

/// Laptops rarely have a serial port, so errors also go to the firmware console.
fn show_on_console(error: &LoaderError) {
    if system::with_stdout(|console| writeln!(console, "MarrowOS can't start: {error}")).is_err() {
        log!("firmware console rejected the error message");
    }
}

/// Does all the work that needs firmware services or can fail.
fn prepare() -> Result<Handoff, LoaderError> {
    cpu::check_features()?;
    let kernel_file = kernel::read_file()?;
    log!("read \\marrow\\kernel.elf, {} bytes", kernel_file.len());
    let image = Image::parse(&kernel_file, KERNEL_IMAGE_RANGE)?;
    let kernel_memory = kernel::load(&image)?;
    log!(
        "loaded {} segments at {:#x}, entry {:#x}",
        image.segments().len(),
        physical_address(kernel_memory),
        image.entry
    );
    let framebuffer = graphics::select_framebuffer();
    let rsdp_address = system::with_config_table(find_rsdp);
    log!("ACPI root pointer at {rsdp_address:#x}");

    let stack = allocate_array(BOOT_STACK_SIZE as usize, 0u8)?;
    let direct_map_size = measure_memory()?;
    let layout = PhysicalLayout {
        kernel_image: physical_address(kernel_memory),
        boot_stack: physical_address(stack),
        framebuffer: framebuffer.map(|info| {
            info.physical_address..info.physical_address.saturating_add(info.byte_length)
        }),
        handoff_code: cpu::handoff_code(),
    };
    let tables = build_page_tables(&image, &layout, direct_map_size)?;
    let boot_info = allocate_array(1, new_boot_info(direct_map_size, rsdp_address, framebuffer))?;
    let regions = reserve_regions()?;
    let code = &layout.handoff_code;
    let claims_in_use = [
        loader_claim(kernel_memory),
        loader_claim(stack),
        loader_claim(tables),
        Claim::from_bytes(code.start, code.end - code.start, RegionKind::Loader),
        loader_claim(boot_info),
        loader_claim(regions),
    ];
    let framebuffer_claim = framebuffer.map(|info| {
        Claim::from_bytes(info.physical_address, info.byte_length, RegionKind::Reserved)
    });
    Ok(Handoff {
        entry: image.entry,
        page_table_root: physical_address(tables),
        boot_info: &mut boot_info[0],
        regions,
        claims_in_use,
        framebuffer_claim,
    })
}

/// Returns the size of the direct map that covers all RAM.
fn measure_memory() -> Result<u64, LoaderError> {
    let memory_map = firmware::memory_map(firmware::MemoryType::LOADER_DATA)
        .map_err(LoaderError::firmware("read the memory map"))?;
    let memory_end = physical_memory_end(memory_map.entries());
    let size = direct_map_size(memory_end).ok_or(LoaderError::MemorySize(memory_end))?;
    log!("memory ends at {memory_end:#x}, direct map covers {size:#x} bytes");
    Ok(size)
}

fn build_page_tables(
    image: &Image,
    layout: &PhysicalLayout,
    direct_map_size: u64,
) -> Result<&'static mut [Table], LoaderError> {
    let mappings = kernel_mappings(image.segments(), layout, direct_map_size);
    let tables = allocate_array(table_capacity(&mappings), Table::EMPTY)?;
    let physical_base = physical_address(tables);
    let mut page_tables = PageTables::new(ContiguousTables::new(tables, physical_base))?;
    for mapping in &mappings {
        page_tables.map(mapping)?;
    }
    log!("built {} page tables at {physical_base:#x}", tables.len());
    Ok(tables)
}

/// Reserves room for the final region list, which is written when nothing can be allocated.
fn reserve_regions() -> Result<&'static mut [MemoryRegion], LoaderError> {
    let descriptor_count = firmware::memory_map(firmware::MemoryType::LOADER_DATA)
        .map_err(LoaderError::firmware("read the memory map"))?
        .len();
    let claim_count = descriptor_count + DESCRIPTOR_SLACK + HANDOFF_CLAIM_COUNT;
    allocate_array(region_capacity(claim_count), MemoryRegion::new(0, 0, RegionKind::Reserved))
}

/// The region fields are filled in once the final memory map is known.
fn new_boot_info(
    direct_map_size: u64,
    rsdp_address: u64,
    framebuffer: Option<FramebufferInfo>,
) -> BootInfo {
    BootInfo {
        magic: MAGIC,
        version: VERSION,
        size: size_of::<BootInfo>() as u32,
        memory_regions: 0,
        memory_region_count: 0,
        direct_map_size,
        rsdp_address,
        framebuffer: framebuffer.unwrap_or(FramebufferInfo::ABSENT),
    }
}

/// Ends boot services and enters the kernel. Any failure from here on is a panic, since there is
/// no firmware left to return to.
fn launch(handoff: Handoff) -> ! {
    let Handoff { entry, page_table_root, boot_info, regions, claims_in_use, framebuffer_claim } =
        handoff;
    log!("exiting boot services");
    // SAFETY: `prepare` has returned, so its protocols and heap allocations are gone. `Handoff`
    // only refers to pages the firmware no longer manages after this call.
    let memory_map = unsafe { firmware::exit_boot_services(None) };
    cpu::disable_interrupts();

    let memory_end = physical_memory_end(memory_map.entries());
    assert!(
        memory_end <= boot_info.direct_map_size,
        "memory grew to {memory_end:#x}, past the direct map"
    );
    let claims = memory_map
        .entries()
        .map(Claim::from_descriptor)
        .chain(claims_in_use.iter().cloned())
        .chain(framebuffer_claim.iter().cloned());
    let region_count = match build_regions(claims, regions) {
        Ok(count) => count,
        Err(error) => panic!("{error}"),
    };
    boot_info.memory_regions = DIRECT_MAP_BASE + physical_address(regions);
    boot_info.memory_region_count = region_count as u64;
    if let Err(error) = boot_info.validate() {
        panic!("inconsistent boot info: {error:?}");
    }
    log!("{} descriptors became {region_count} memory regions", memory_map.len());

    let boot_info_address = DIRECT_MAP_BASE + &raw const *boot_info as u64;
    log!("entering kernel at {entry:#x}");
    serial::flush();
    // SAFETY: `prepare` ran `check_features` and built tables that map the handoff code, the
    // kernel image, the boot stack and, through the direct map, `BootInfo`. The entry point was
    // validated to lie in the kernel's code. Boot services have ended.
    unsafe {
        cpu::enable_protections();
        cpu::enter_kernel(page_table_root, BOOT_STACK_TOP, entry, boot_info_address as *const _)
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    match info.location() {
        Some(location) => log!("panic: {} at {location}", info.message()),
        None => log!("panic: {}", info.message()),
    }
    cpu::halt()
}
