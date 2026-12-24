//! The code that the CPU jumps to on an exception.

use super::exception::{Exception, ExceptionFrame, VECTOR_COUNT, has_error_code};
use crate::log;
use core::arch::{asm, naked_asm};

/// Only the CPU may enter these, through a gate.
pub type EntryPoint = unsafe extern "sysv64" fn() -> !;

macro_rules! entry_points {
    ($($vector:literal)*) => { [$(enter::<$vector>),*] };
}

pub static ENTRY_POINTS: [EntryPoint; VECTOR_COUNT] = entry_points!(
    0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31
);

/// The CPU aligns the stack to 16 bytes before it pushes, so a frame of this size leaves it
/// aligned for the call to `handle`.
const _: () = assert!(size_of::<ExceptionFrame>().is_multiple_of(16));

/// Completes the stack to the same layout for every vector.
#[unsafe(naked)]
unsafe extern "sysv64" fn enter<const VECTOR: usize>() -> ! {
    naked_asm!(
        ".if {has_error_code} == 0",
        "push 0",
        ".endif",
        "push {vector}",
        "jmp {save_registers}",
        has_error_code = const has_error_code(VECTOR) as u8,
        vector = const VECTOR,
        save_registers = sym save_registers,
    )
}

/// Pushes the general registers in the order of [`ExceptionFrame`] and calls [`handle`]. A null
/// frame pointer ends the chain that a stack walk follows.
#[unsafe(naked)]
unsafe extern "sysv64" fn save_registers() -> ! {
    naked_asm!(
        "cld",
        "push rax",
        "push rbx",
        "push rcx",
        "push rdx",
        "push rsi",
        "push rdi",
        "push rbp",
        "push r8",
        "push r9",
        "push r10",
        "push r11",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov rdi, rsp",
        "xor ebp, ebp",
        "call {handle}",
        "ud2",
        handle = sym handle,
    )
}

/// Every exception is fatal.
extern "sysv64" fn handle(frame: &ExceptionFrame) -> ! {
    let (cr2, cr3): (u64, u64);
    // SAFETY: reading these control registers has no side effect.
    unsafe {
        asm!("mov {}, cr2", "mov {}, cr3", out(reg) cr2, out(reg) cr3,
            options(nomem, nostack, preserves_flags));
    }
    log::report_exception(&Exception { frame, cr2, cr3 })
}
