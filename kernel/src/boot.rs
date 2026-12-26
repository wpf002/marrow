//! The boot sequence, from the loader's jump to the end of the main thread.

use crate::handoff::{self, Handoff};
use crate::log::{self, Level};
use crate::memory::stack::KernelStack;
use crate::memory::{self, MemoryError};
use crate::{
    arch,
    descriptors::Descriptor,
    drivers,
    drivers::registry::{block_devices, network_devices},
    error,
    fs::{self, path::Path},
    info, memory_summary, net,
    process::log_lines::Ended,
    process::table::{Parent, Relations},
    process::{self, Argument, ProcessId, Setup, SpawnError},
    random_numbers, task,
    terminal::{self, TerminalId},
    time, warning,
};
use bootinfo::layout::PAGE_SIZE;
use bootinfo::{BootInfo, FramebufferInfo, MemoryRegion};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const INIT_FILE: &str = "/bin/init";
/// The current directory, and the name the program is called by.
const INIT_ARGUMENTS: &[u8] = b"/\0/bin/init\0";

/// # Safety
/// Must be called once, by the entry point, in the machine state described in [`bootinfo`].
pub unsafe fn run(boot_info: *const BootInfo) -> ! {
    arch::init();
    let serial = log::attach_serial();
    info!("MarrowOS {VERSION}");

    // SAFETY: the caller guarantees the direct map, and nothing writes to the memory that
    // holds the boot information.
    let handoff = match unsafe { handoff::read(boot_info) } {
        Ok(handoff) => handoff,
        Err(error) => {
            error!("invalid boot information: {error}");
            arch::halt_forever();
        }
    };
    let Handoff { info, regions } = handoff;

    let screen = screen(info);
    if let Some(framebuffer) = &screen {
        // SAFETY: the loader mapped the framebuffer at the address in `info`, which the handoff
        // checks placed in the MMIO range. Nothing else uses that memory.
        if let Err(error) = unsafe { log::attach_screen(framebuffer) } {
            error!("no screen output: {error:?}");
        }
    }
    log::write_to_screen(format_args!("MarrowOS {VERSION}"));
    if serial.is_err() {
        error!("no serial output: COM1 not found");
    }

    report_framebuffer(screen.as_ref());
    report_memory(regions);

    // SAFETY: `arch::init` loaded the kernel's descriptor tables, and the loader made `handoff`
    // for this boot.
    let memory = unsafe { memory::init(&handoff) };
    if let Err(error) = memory.and_then(|()| guard_exception_stacks()) {
        error!("can't set up memory: {error}");
        arch::halt_forever();
    }

    // SAFETY: `memory::init` has checked `regions` and loaded the kernel's direct map, and this is
    // the only call.
    if let Err(error) = unsafe { time::init(root_pointer(info), regions) } {
        error!("can't start the timer: {error}");
        arch::halt_forever();
    }
    if let Err(error) = task::init() {
        error!("can't start threads: {error}");
        arch::halt_forever();
    }
    #[cfg(feature = "guest-tests")]
    crate::guest_tests::prepare_memory();
    // SAFETY: `memory::init` has accepted `regions`, and this is the only call.
    unsafe { drivers::init(root_pointer(info), regions) };

    finish()
}

#[cfg(feature = "guest-tests")]
fn screen(info: &BootInfo) -> Option<FramebufferInfo> {
    let screen = info.screen().copied();
    if crate::guest_tests::has_narrow_screen() {
        screen.map(crate::guest_tests::narrow)
    } else {
        screen
    }
}

#[cfg(not(feature = "guest-tests"))]
fn screen(info: &BootInfo) -> Option<FramebufferInfo> {
    info.screen().copied()
}

#[cfg(feature = "guest-tests")]
fn root_pointer(info: &BootInfo) -> u64 {
    if crate::guest_tests::hides_acpi() { 0 } else { info.rsdp_address }
}

#[cfg(not(feature = "guest-tests"))]
fn root_pointer(info: &BootInfo) -> u64 {
    info.rsdp_address
}

/// Moves the exception stacks from the kernel image, where an overflow would run into other data,
/// to stacks with guard pages.
fn guard_exception_stacks() -> Result<(), MemoryError> {
    const PAGE_COUNT: u64 = (arch::EXCEPTION_STACK_SIZE as u64).div_ceil(PAGE_SIZE);
    let [double_fault, nmi, page_fault, debug, machine_check] = [
        KernelStack::allocate(PAGE_COUNT)?,
        KernelStack::allocate(PAGE_COUNT)?,
        KernelStack::allocate(PAGE_COUNT)?,
        KernelStack::allocate(PAGE_COUNT)?,
        KernelStack::allocate(PAGE_COUNT)?,
    ]
    .map(|stack| {
        let top = stack.top();
        // The CPU uses the stack from now on, so it must never be unmapped.
        core::mem::forget(stack);
        top
    });
    // SAFETY: each address is the top of a new stack of the required size that stays mapped and
    // is known only here.
    unsafe {
        arch::set_exception_stacks(&arch::ExceptionStackTops {
            double_fault,
            nmi,
            page_fault,
            debug,
            machine_check,
        });
    }
    Ok(())
}

#[cfg(feature = "guest-tests")]
fn finish() -> ! {
    if crate::guest_tests::has_narrow_screen() {
        run_system();
    }
    random_numbers::start();
    crate::guest_tests::run()
}

#[cfg(not(feature = "guest-tests"))]
fn finish() -> ! {
    run_system()
}

fn run_system() -> ! {
    fs::mount_root(&block_devices());
    log::write_to_screen(format_args!("Boot Complete"));
    log::write_to_serial(Level::Info, format_args!("boot complete"));
    log::finish_boot();
    random_numbers::start();
    net::start(network_devices());
    match start_init() {
        Ok(id) => {
            terminal::start();
            if let Some(status) = process::wait(id) {
                let status = Ended(status);
                error!("{INIT_FILE} ended, so nothing starts a new shell: {status}");
            }
        }
        Err(error) => error!("can't start {INIT_FILE}, so there is no shell: {error}"),
    }
    task::exit()
}

/// The machine goes on without it after an error. Any program can change the file, and starting it
/// again would only repeat what went wrong.
fn start_init() -> Result<ProcessId, SpawnError> {
    let path = Path::parse(INIT_FILE.as_bytes()).map_err(SpawnError::File)?;
    let relations =
        Relations { is_init: true, takes_foreground: true, ..Relations::child_of(Parent::Kernel) };
    let descriptors = [Some(Descriptor::Terminal(TerminalId::MACHINE)); 3];
    let argument = Argument::Block(INIT_ARGUMENTS);
    let before_program = |id| info!("process {id} runs {INIT_FILE} from the root filesystem");
    process::spawn_file(path, &Setup { relations, descriptors, argument, before_program })
}

fn report_framebuffer(framebuffer: Option<&FramebufferInfo>) {
    let Some(framebuffer) = framebuffer else {
        warning!("no screen, going on with the serial port");
        return;
    };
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
