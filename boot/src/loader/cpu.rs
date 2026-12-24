//! CPU state the kernel relies on, and the jump into it.

use super::error::LoaderError;
use bootinfo::BootInfo;
use core::arch::x86_64::__cpuid;
use core::arch::{asm, global_asm};
use core::ops::Range;

const EXTENDED_FEATURE_LEAF: u32 = 0x8000_0001;
const FEATURE_NO_EXECUTE: u32 = 1 << 20;
const EFER: u32 = 0xc000_0080;
const EFER_NO_EXECUTE_ENABLE: u64 = 1 << 11;
const CR0_WRITE_PROTECT: u64 = 1 << 16;
const CR4_GLOBAL_PAGES: u64 = 1 << 7;
const CR4_FIVE_LEVEL_PAGING: u64 = 1 << 12;

/// Checks what [`enter_kernel`] needs while an error can still be returned to the firmware.
pub fn check_features() -> Result<(), LoaderError> {
    let has_no_execute = __cpuid(0x8000_0000).eax >= EXTENDED_FEATURE_LEAF
        && __cpuid(EXTENDED_FEATURE_LEAF).edx & FEATURE_NO_EXECUTE != 0;
    if !has_no_execute {
        return Err(LoaderError::NoExecuteUnsupported);
    }
    if read_cr4() & CR4_FIVE_LEVEL_PAGING != 0 {
        return Err(LoaderError::FiveLevelPagingActive);
    }
    Ok(())
}

pub fn disable_interrupts() {
    // SAFETY: masking interrupts can't break memory safety, and no code waits for one.
    unsafe { asm!("cli", options(nomem, nostack)) };
}

pub fn halt() -> ! {
    disable_interrupts();
    loop {
        // SAFETY: halting has no effect on memory, and the loader runs in ring 0.
        unsafe { asm!("hlt", options(nomem, nostack)) };
    }
}

/// Sets `EFER.NXE` and `CR0.WP`, and drops the firmware's global TLB entries, which would
/// otherwise survive the CR3 switch.
///
/// # Safety
///
/// [`check_features`] must have succeeded and boot services must have ended.
pub unsafe fn enable_protections() {
    // SAFETY: the caller checked that the CPU has NXE. Once boot services have ended, no
    // firmware code runs that relies on writing to read-only pages or on global pages.
    unsafe {
        asm!(
            "rdmsr",
            "or eax, {no_execute_enable:e}",
            "wrmsr",
            no_execute_enable = in(reg) EFER_NO_EXECUTE_ENABLE as u32,
            in("ecx") EFER,
            out("eax") _,
            out("edx") _,
            options(nostack),
        );
        asm!(
            "mov {cr0}, cr0",
            "or {cr0}, {write_protect}",
            "mov cr0, {cr0}",
            cr0 = out(reg) _,
            write_protect = in(reg) CR0_WRITE_PROTECT,
            options(nostack),
        );
        asm!("mov cr4, {}", in(reg) read_cr4() & !CR4_GLOBAL_PAGES, options(nostack));
    }
}

fn read_cr4() -> u64 {
    let value;
    // SAFETY: reading CR4 has no side effects, and the loader runs in ring 0.
    unsafe { asm!("mov {}, cr4", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

// The only loader code that runs on the new page tables. It keeps everything in registers, so
// neither the loader's stack nor its data has to be mapped there. `call` pushes a return address
// to give the kernel the stack alignment of a normal function entry, and the zero frame pointer
// ends stack traces.
global_asm!(
    ".text",
    ".global marrow_enter_kernel",
    ".global marrow_enter_kernel_end",
    "marrow_enter_kernel:",
    "cli",
    "cld",
    "mov cr3, rdi",
    "mov rsp, rsi",
    "xor ebp, ebp",
    "mov rdi, rcx",
    "call rdx",
    "ud2",
    "marrow_enter_kernel_end:",
);

unsafe extern "sysv64" {
    fn marrow_enter_kernel(
        page_table_root: u64,
        stack_top: u64,
        entry: u64,
        boot_info: *const BootInfo,
    ) -> !;
    static marrow_enter_kernel_end: u8;
}

/// Addresses of the code that must be identity mapped in the new page tables.
pub fn handoff_code() -> Range<u64> {
    let start = marrow_enter_kernel as *const () as u64;
    let end = &raw const marrow_enter_kernel_end as u64;
    start..end
}

/// Switches to the kernel's page tables and stack and calls its entry point.
///
/// # Safety
///
/// `page_table_root` must be the physical address of tables that map [`handoff_code`] at its
/// current address, the kernel image, a stack ending at `stack_top`, and `boot_info`. `entry`
/// must be the kernel's entry point, and [`enable_protections`] must have run.
pub unsafe fn enter_kernel(
    page_table_root: u64,
    stack_top: u64,
    entry: u64,
    boot_info: *const BootInfo,
) -> ! {
    // SAFETY: the caller guarantees that execution can continue on the new tables and stack.
    unsafe { marrow_enter_kernel(page_table_root, stack_top, entry, boot_info) }
}
