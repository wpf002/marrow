//! The boot sequence, from the loader's jump to the end of the main thread.

use crate::handoff::{self, Handoff};
use crate::log;
#[cfg(not(feature = "guest-tests"))]
use crate::log::Level;
use crate::memory::stack::KernelStack;
use crate::memory::{self, MemoryError};
use crate::{arch, drivers, error, info, memory_summary, task, time};
#[cfg(not(feature = "guest-tests"))]
use crate::{
    drivers::registry::block_devices,
    fs::{self, path::Path},
    process::{self, ProcessId, SpawnError, table::Parent},
    warning,
};
#[cfg(not(feature = "guest-tests"))]
use abi::ExitStatus;
use bootinfo::layout::PAGE_SIZE;
use bootinfo::{BootInfo, FramebufferInfo, MemoryRegion};
#[cfg(not(feature = "guest-tests"))]
use core::{fmt, time::Duration};

const VERSION: &str = env!("CARGO_PKG_VERSION");
#[cfg(not(feature = "guest-tests"))]
const FIRST_PROGRAM: &str = "hello";
#[cfg(not(feature = "guest-tests"))]
const FIRST_PROGRAM_FILE: &str = "/bin/hello";
#[cfg(not(feature = "guest-tests"))]
const FIRST_PROGRAM_FILE_TIME_LIMIT: Duration = Duration::from_secs(10);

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
    crate::guest_tests::run()
}

#[cfg(not(feature = "guest-tests"))]
fn finish() -> ! {
    fs::mount_root(&block_devices());
    if let Err(problem) = run_first_program() {
        error!("{FIRST_PROGRAM}: {problem}");
        arch::halt_forever();
    }
    log::write_to_screen(format_args!("Boot Complete"));
    log::write_to_serial(Level::Info, format_args!("boot complete"));
    task::exit()
}

/// Shows that programs run before the boot counts as complete.
#[cfg(not(feature = "guest-tests"))]
fn run_first_program() -> Result<(), FirstProgramError> {
    if fs::has_root() {
        run_first_program_file();
        return Ok(());
    }
    let id = process::spawn(FIRST_PROGRAM, 0).map_err(FirstProgramError::Spawn)?;
    match process::wait(id) {
        Some(ExitStatus::Exited(0)) => Ok(()),
        status => Err(FirstProgramError::Ended(status)),
    }
}

/// Only warns about problems. Any program can change the file, and neither that nor a damaged
/// filesystem must keep the machine from starting.
#[cfg(not(feature = "guest-tests"))]
fn run_first_program_file() {
    let id = match start_first_program_file() {
        Ok(id) => id,
        Err(error) => {
            warning!("can't start {FIRST_PROGRAM_FILE}: {error}");
            return;
        }
    };
    if !process::ends_within(id, FIRST_PROGRAM_FILE_TIME_LIMIT) {
        warning!("{FIRST_PROGRAM_FILE} still runs, the boot goes on without it");
        return;
    }
    let status = process::wait(id);
    if status != Some(ExitStatus::Exited(0)) {
        warning!("{FIRST_PROGRAM_FILE} ended with {status:?}");
    }
}

#[cfg(not(feature = "guest-tests"))]
fn start_first_program_file() -> Result<ProcessId, SpawnError> {
    let path = Path::parse(FIRST_PROGRAM_FILE.as_bytes()).map_err(SpawnError::File)?;
    let id = process::spawn_file(Parent::Kernel, path, 0)?;
    info!("process {id} runs {FIRST_PROGRAM_FILE} from the root filesystem");
    Ok(id)
}

#[cfg(not(feature = "guest-tests"))]
enum FirstProgramError {
    Spawn(SpawnError),
    Ended(Option<ExitStatus>),
}

#[cfg(not(feature = "guest-tests"))]
impl fmt::Display for FirstProgramError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(error) => write!(formatter, "can't start: {error}"),
            Self::Ended(status) => write!(formatter, "ended with {status:?}"),
        }
    }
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
