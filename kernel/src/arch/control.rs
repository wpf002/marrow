//! Control state that the firmware leaves behind and that ring 3 code could otherwise use or trip
//! over. The kernel sets all of it, so that nothing depends on the firmware.

use super::entry::enter_by_system_call;
use super::mmu::{
    EFER, EFER_NO_EXECUTE_ENABLE, read_cr4, read_model_specific_register, write_cr4,
    write_model_specific_register,
};
use super::tables::{CODE_SELECTOR, DATA_SELECTOR};
use core::arch::asm;

const CR4_PHYSICAL_ADDRESS_EXTENSION: u64 = 1 << 5;
const CR4_MACHINE_CHECK: u64 = 1 << 6;
const CR4_FXSAVE_SUPPORT: u64 = 1 << 9;
const CR4_SIMD_EXCEPTIONS: u64 = 1 << 10;
const CR4_FIVE_LEVEL_PAGING: u64 = 1 << 12;
/// Can't change in 64-bit mode, or belongs to the firmware's error reporting.
const CR4_KEPT: u64 = CR4_PHYSICAL_ADDRESS_EXTENSION | CR4_MACHINE_CHECK | CR4_FIVE_LEVEL_PAGING;

const EFER_SYSTEM_CALLS: u64 = 1 << 0;
const EFER_LONG_MODE: u64 = 1 << 8 | 1 << 10;

const DR7_RESET_VALUE: u64 = 0x400;
/// Only the bit that is always set.
const PLAIN_FLAGS: u64 = 0x2;

const SYSENTER_SELECTOR: u32 = 0x174;
const SYSENTER_STACK: u32 = 0x175;
const SYSENTER_ENTRY: u32 = 0x176;
const SYSTEM_CALL_SELECTORS: u32 = 0xc000_0081;
const SYSTEM_CALL_ENTRY: u32 = 0xc000_0082;
/// For 32-bit code, which no segment allows.
const SYSTEM_CALL_ENTRY_32_BIT: u32 = 0xc000_0083;
pub const SYSTEM_CALL_FLAG_MASK: u32 = 0xc000_0084;
const FS_BASE: u32 = 0xc000_0100;
const GS_BASE: u32 = 0xc000_0101;
const INACTIVE_GS_BASE: u32 = 0xc000_0102;

/// The flags that `syscall` clears: all but the bit that is always set and the reserved ones.
/// Among them are interrupts (bit 9), trap (8), direction (10), alignment check (18), nested task
/// (14), resume (16) and the I/O privilege level (12 and 13).
pub const CLEARED_FLAGS: u64 = 0x3f_7fd5;

/// `syscall` takes the kernel's code segment from here and its data segment from the slot after
/// it. The selectors for `sysret` stay null, because the kernel never uses that.
const KERNEL_SELECTORS: u64 = (CODE_SELECTOR as u64) << 32;
const _: () = assert!(DATA_SELECTOR == CODE_SELECTOR + 8);

/// The kernel's segments must be loaded.
pub fn init() {
    // SAFETY: every x86_64 CPU has `FXSAVE`, SSE exceptions and these registers. The bits taken
    // away belong to features that the kernel doesn't use, and neither do its page tables. No
    // segment refers to a local table, and the kernel sets no breakpoint. The entry point for
    // system calls is valid as long as the kernel's GDT is loaded.
    unsafe {
        write_cr4(read_cr4() & CR4_KEPT | CR4_FXSAVE_SUPPORT | CR4_SIMD_EXCEPTIONS);
        asm!(
            "lldt {null:x}",
            "mov dr7, {breakpoints}",
            "push {flags}",
            "popfq",
            null = in(reg) 0_u16,
            breakpoints = in(reg) DR7_RESET_VALUE,
            flags = const PLAIN_FLAGS,
        );
        for register in [
            SYSENTER_SELECTOR,
            SYSENTER_STACK,
            SYSENTER_ENTRY,
            SYSTEM_CALL_ENTRY_32_BIT,
            FS_BASE,
            GS_BASE,
            INACTIVE_GS_BASE,
        ] {
            write_model_specific_register(register, 0);
        }
        write_model_specific_register(SYSTEM_CALL_SELECTORS, KERNEL_SELECTORS);
        write_model_specific_register(
            SYSTEM_CALL_ENTRY,
            enter_by_system_call as *const () as usize as u64,
        );
        write_model_specific_register(SYSTEM_CALL_FLAG_MASK, CLEARED_FLAGS);
        let kept = read_model_specific_register(EFER) & (EFER_LONG_MODE | EFER_NO_EXECUTE_ENABLE);
        write_model_specific_register(EFER, kept | EFER_SYSTEM_CALLS);
    }
}
