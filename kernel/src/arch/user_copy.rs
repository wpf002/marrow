//! The only instruction that accesses user memory.

use super::exception::{ExceptionFrame, PAGE_FAULT};
use super::mmu::is_user_access_prevented;
use core::arch::naked_asm;

/// Length of `rep movsb`.
const COPY_INSTRUCTION_SIZE: u64 = 2;

/// Copies bytes between kernel and user memory. Returns false if that ran into a page fault. Then
/// any part of the destination may have changed.
///
/// # Safety
/// The user range must lie in the lower half. The kernel range must be valid for the access, and
/// nothing else may use it.
pub unsafe fn copy_user_bytes(destination: u64, source: u64, byte_length: u64) -> bool {
    // SAFETY: passed on to the caller. The flag tells if the CPU has `stac`.
    unsafe { copy(destination, source, byte_length, is_user_access_prevented().into()) == 0 }
}

/// Returns the number of bytes that were not copied.
#[unsafe(naked)]
unsafe extern "sysv64" fn copy(
    destination: u64,
    source: u64,
    byte_length: u64,
    has_smap: u64,
) -> u64 {
    naked_asm!(
        "mov r8, rcx",
        "mov rcx, rdx",
        "test r8, r8",
        "jz {copy_instruction}",
        "stac",
        "jmp {copy_instruction}",
        copy_instruction = sym copy_instruction,
    )
}

/// The second part of [`copy`]. It starts with the instruction that may fault, so that its address
/// is known.
#[unsafe(naked)]
unsafe extern "sysv64" fn copy_instruction() {
    naked_asm!("rep movsb", "test r8, r8", "jz 2f", "clac", "2:", "mov rax, rcx", "ret",)
}

/// If the frame is that of a page fault at a user address in [`copy`], makes it go on after the
/// copy, which leaves the number of missing bytes, and returns true.
pub fn recover_copy(frame: &mut ExceptionFrame, fault_address: u64) -> bool {
    let copy_address = copy_instruction as *const () as usize as u64;
    let is_recoverable = !frame.is_from_user()
        && frame.vector == PAGE_FAULT as u64
        && frame.rip == copy_address
        && fault_address < abi::layout::USER_END;
    if is_recoverable {
        frame.rip = copy_address + COPY_INSTRUCTION_SIZE;
    }
    is_recoverable
}
