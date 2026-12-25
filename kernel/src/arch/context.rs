//! Switching the CPU from one thread's stack to another's.
//!
//! [`switch`] is an ordinary function call to the compiler, so only the registers that a call
//! preserves need saving here. A preempted thread's other registers are in the frame that the
//! interrupt entry pushed on the same stack.
//!
//! RFLAGS aren't saved. A call doesn't preserve the arithmetic flags, the direction flag is clear at
//! every call, and interrupts are always masked during a switch. Each side afterwards restores its
//! own interrupt flag, by `iretq` if it was preempted. There is no FPU or SSE state either: the
//! kernel is compiled without such instructions, and CR0.TS makes any use fault.

use core::arch::naked_asm;

/// The CPU state that a stack must have at a function call.
const STACK_ALIGNMENT: u64 = 16;

/// What [`switch`] pops, lowest address first.
#[repr(C)]
struct SavedRegisters {
    r15: u64,
    r14: u64,
    r13: u64,
    r12: u64,
    rbx: u64,
    rbp: u64,
    return_address: u64,
}

/// Where a new thread starts, with interrupts masked. Gets the address of the thread's argument on
/// its stack, and what [`switch`] returned.
pub type ThreadStart<Argument> = extern "sysv64" fn(*mut Argument, u64) -> !;

/// Puts `argument` on a new stack and returns the stack pointer that makes [`switch`] call `start`
/// on it. `start` must take the argument over by reading it.
///
/// # Safety
/// `top` must be the page-aligned end of a writable stack that nothing uses, with room for the
/// argument and for what `start` needs.
pub unsafe fn prepare_stack<Argument>(
    top: u64,
    argument: Argument,
    start: ThreadStart<Argument>,
) -> u64 {
    let alignment = STACK_ALIGNMENT.max(align_of::<Argument>() as u64);
    let argument_address = (top - size_of::<Argument>() as u64) & !(alignment - 1);
    let stack_pointer = argument_address - size_of::<SavedRegisters>() as u64;
    let registers = SavedRegisters {
        r15: 0,
        r14: 0,
        r13: 0,
        r12: argument_address,
        rbx: start as usize as u64,
        rbp: 0,
        return_address: enter_thread as *const () as u64,
    };
    // SAFETY: both places are aligned, don't overlap, and lie in the stack that the caller owns.
    unsafe {
        core::ptr::with_exposed_provenance_mut::<Argument>(argument_address as usize)
            .write(argument);
        core::ptr::with_exposed_provenance_mut::<SavedRegisters>(stack_pointer as usize)
            .write(registers);
    }
    stack_pointer
}

/// Saves the caller's state on its stack and continues on another one. Returns when something
/// switches back, with the stack pointer of the thread that ran until then.
///
/// # Safety
/// Interrupts must be masked. `stack_pointer` must come from [`prepare_stack`] or from a return of
/// this function, must not have been used since, and its stack must still be mapped.
#[unsafe(naked)]
pub unsafe extern "sysv64" fn switch(stack_pointer: u64) -> u64 {
    naked_asm!(
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov rax, rsp",
        "mov rsp, rdi",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
    )
}

/// Reached by the `ret` in [`switch`], with the registers that [`prepare_stack`] chose. A null
/// return address and frame pointer end the chain that a stack walk follows.
#[unsafe(naked)]
unsafe extern "sysv64" fn enter_thread() -> ! {
    naked_asm!("mov rdi, r12", "mov rsi, rax", "push 0", "jmp rbx")
}
