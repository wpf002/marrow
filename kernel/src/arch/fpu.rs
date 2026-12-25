//! The x87, MMX and SSE state of user programs.
//!
//! The kernel is compiled without floating point. CR0.TS stays set while a thread runs that has no
//! user program, which turns any such instruction into exception 7. Only the thread of a program
//! clears it, so its state stays in the CPU while the kernel works for it.

use super::mmu::{read_cr0, write_cr0};
use core::arch::asm;
use core::ptr::with_exposed_provenance_mut;

const CR0_MONITOR_COPROCESSOR: u64 = 1 << 1;
const CR0_EMULATION: u64 = 1 << 2;
pub(super) const CR0_TASK_SWITCHED: u64 = 1 << 3;
const CR0_NUMERIC_ERROR: u64 = 1 << 5;
const CR0_ALIGNMENT_MASK: u64 = 1 << 18;

/// What `FXSAVE` stores.
pub const STATE_SIZE: u64 = 512;
pub const STATE_ALIGNMENT: u64 = 16;

const CONTROL_WORD_INDEX: usize = 0;
const MXCSR_INDEX: usize = 6;
/// All exceptions masked, extended precision.
const DEFAULT_CONTROL_WORD: u32 = 0x37f;
/// All exceptions masked.
const DEFAULT_MXCSR: u32 = 0x1f80;
/// What a program starts with. The registers are empty or zero.
const DEFAULT_STATE: [u32; STATE_SIZE as usize / size_of::<u32>()] = {
    let mut state = [0; STATE_SIZE as usize / size_of::<u32>()];
    state[CONTROL_WORD_INDEX] = DEFAULT_CONTROL_WORD;
    state[MXCSR_INDEX] = DEFAULT_MXCSR;
    state
};

/// Any value that belongs to no program.
static NEUTRAL_OPERAND: u32 = 0;

/// Makes every x87, MMX and SSE instruction raise exception 7 until [`allow_use`]. With emulation
/// on, some would raise exception 6 instead. Floating point errors arrive as exceptions, and
/// misaligned accesses never do.
pub fn init() {
    let kept = read_cr0() & !(CR0_EMULATION | CR0_ALIGNMENT_MASK);
    // SAFETY: the kernel has no instruction that these bits affect.
    unsafe { write_cr0(kept | CR0_MONITOR_COPROCESSOR | CR0_TASK_SWITCHED | CR0_NUMERIC_ERROR) };
}

pub(super) fn forbid_use() {
    // SAFETY: as for `init`.
    unsafe { write_cr0(read_cr0() | CR0_TASK_SWITCHED) };
}

pub(super) fn allow_use() {
    // SAFETY: the kernel has no instruction that the flag affects.
    unsafe { asm!("clts", options(nomem, nostack, preserves_flags)) };
}

/// # Safety
/// `address` must be that of [`STATE_SIZE`] writable bytes, aligned to [`STATE_ALIGNMENT`], that
/// nothing else uses.
pub(super) unsafe fn write_default_state(address: u64) {
    let state = with_exposed_provenance_mut(address as usize);
    // SAFETY: the caller vouches for the address.
    unsafe { core::ptr::write(state, DEFAULT_STATE) };
}

/// The use of the FPU must be allowed.
///
/// # Safety
/// As for [`write_default_state`].
pub(super) unsafe fn save(address: u64) {
    // SAFETY: the caller vouches for the address.
    unsafe { asm!("fxsave64 [{}]", in(reg) address, options(nostack, preserves_flags)) };
}

/// The use of the FPU must be allowed.
///
/// Some CPUs restore the addresses of the last x87 instruction and its operand only if an x87
/// exception is pending, and would show those of another program. Loading a constant replaces them.
/// It needs a free register and no pending exception, hence the first two instructions.
///
/// # Safety
/// `address` must come from [`write_default_state`] or [`save`], and the state must be unchanged.
/// Any other value could set reserved bits, which faults.
pub(super) unsafe fn restore(address: u64) {
    // SAFETY: the caller vouches for the state, and the kernel keeps nothing in these registers.
    unsafe {
        asm!(
            "fnclex",
            "emms",
            "fild dword ptr [rip + {neutral}]",
            "fxrstor64 [{address}]",
            neutral = sym NEUTRAL_OPERAND,
            address = in(reg) address,
            options(nostack, preserves_flags),
        );
    }
}
