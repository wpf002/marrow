//! Keeps the kernel off the FPU. It is compiled without floating point, so interrupts and thread
//! switches don't save the FPU's state.

use super::mmu::{read_cr0, read_cr4, write_cr0, write_cr4};

const CR0_MONITOR_COPROCESSOR: u64 = 1 << 1;
const CR0_EMULATION: u64 = 1 << 2;
const CR0_TASK_SWITCHED: u64 = 1 << 3;
const CR4_FXSAVE_SUPPORT: u64 = 1 << 9;

/// Makes every x87, MMX and SSE instruction raise exception 7. With emulation on, or without
/// `FXSAVE` support, some would raise exception 6 instead.
pub fn forbid_use() {
    // SAFETY: every x86_64 CPU has `FXSAVE`. The kernel has no instruction that these bits affect.
    unsafe {
        write_cr4(read_cr4() | CR4_FXSAVE_SUPPORT);
        write_cr0(read_cr0() & !CR0_EMULATION | CR0_MONITOR_COPROCESSOR | CR0_TASK_SWITCHED);
    }
}
