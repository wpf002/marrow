//! The code that the CPU jumps to on an exception, an interrupt or a system call.

use super::cpu::{disable_interrupts, enable_interrupts};
use super::exception::{
    DEBUG, DOUBLE_FAULT, Exception, ExceptionFrame, GENERAL_PROTECTION_FAULT, MACHINE_CHECK, NMI,
    PAGE_FAULT, VECTOR_COUNT, has_error_code,
};
use super::tables::{GATE_COUNT, USER_CODE_SELECTOR, USER_DATA_SELECTOR};
use super::user_copy::recover_copy;
use crate::{interrupts, log, process, syscall};
use core::arch::{asm, naked_asm};
use core::sync::atomic::AtomicU64;

/// Only the CPU may enter these, through a gate.
pub type EntryPoint = unsafe extern "sysv64" fn() -> !;

macro_rules! entry_points {
    ($($vector:literal)*) => { [$(enter::<$vector>),*] };
}

pub static ENTRY_POINTS: [EntryPoint; VECTOR_COUNT] = entry_points!(
    0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31
);

/// Where `syscall` finds the kernel stack of the running thread. The CPU has another copy for
/// exceptions and interrupts in the task state segment.
pub(super) static SYSTEM_CALL_STACK: AtomicU64 = AtomicU64::new(0);
/// Holds the user's stack pointer for a few instructions at the start of a system call, with
/// interrupts masked.
static USER_STACK_POINTER: AtomicU64 = AtomicU64::new(0);

/// The CPU aligns the stack to 16 bytes before it pushes, and [`SYSTEM_CALL_STACK`] is aligned, so a
/// frame of this size leaves the stack aligned for the call to a handler.
const _: () = assert!(size_of::<ExceptionFrame>().is_multiple_of(16));

/// Completes the general registers of an [`ExceptionFrame`], calls the handler with the frame, and
/// returns to it.
///
/// Nothing but the register values comes from the interrupted code. The flags that it could have
/// set to harm the kernel are cleared first: the direction flag and the alignment check flag, which
/// suspends SMAP. `clac` would clear that one too, but not every CPU has it. A null frame pointer
/// ends the chain that a stack walk follows.
macro_rules! handle_frame {
    ($handler:path) => {
        naked_asm!(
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
            "pushfq",
            "and dword ptr [rsp], {kept_flags}",
            "popfq",
            "mov rdi, rsp",
            "xor ebp, ebp",
            "call {handler}",
            "jmp {restore_registers}",
            kept_flags = const !(DIRECTION_FLAG | ALIGNMENT_CHECK_FLAG),
            handler = sym $handler,
            restore_registers = sym restore_registers,
        )
    };
}

const DIRECTION_FLAG: i32 = 1 << 10;
const ALIGNMENT_CHECK_FLAG: i32 = 1 << 18;

/// Completes the stack to the same layout for every vector.
#[unsafe(naked)]
unsafe extern "sysv64" fn enter<const VECTOR: usize>() -> ! {
    naked_asm!(
        ".if {has_error_code} == 0",
        "push 0",
        ".endif",
        "push {vector}",
        ".if {may_block}",
        "jmp {leave_exception_stack}",
        ".else",
        "jmp {save_registers}",
        ".endif",
        has_error_code = const has_error_code(VECTOR) as u8,
        vector = const VECTOR,
        may_block = const matches!(VECTOR, DEBUG | PAGE_FAULT) as u8,
        leave_exception_stack = sym leave_exception_stack,
        save_registers = sym save_registers,
    )
}

/// For exceptions that arrive on a stack of their own but don't stop the kernel if ring 3 caused
/// them. Handling those blocks, and meanwhile the next one would overwrite the frame. So this moves
/// the frame to the kernel stack of the thread, where the CPU would have put it without a stack for
/// the exception. Interrupts are masked, and no exception but a fatal one can strike here.
#[unsafe(naked)]
unsafe extern "sysv64" fn leave_exception_stack() -> ! {
    naked_asm!(
        "test byte ptr [rsp + 24], 3",
        "jz {save_registers}",
        "push rax",
        "push rcx",
        "mov rax, [rip + {kernel_stack}]",
        // The seven values from ss down to the vector.
        "mov rcx, [rsp + 64]",
        "mov [rax - 8], rcx",
        "mov rcx, [rsp + 56]",
        "mov [rax - 16], rcx",
        "mov rcx, [rsp + 48]",
        "mov [rax - 24], rcx",
        "mov rcx, [rsp + 40]",
        "mov [rax - 32], rcx",
        "mov rcx, [rsp + 32]",
        "mov [rax - 40], rcx",
        "mov rcx, [rsp + 24]",
        "mov [rax - 48], rcx",
        "mov rcx, [rsp + 16]",
        "mov [rax - 56], rcx",
        // Then rax, which the pop below takes back.
        "mov rcx, [rsp + 8]",
        "mov [rax - 64], rcx",
        "mov rcx, [rsp]",
        "lea rsp, [rax - 64]",
        "pop rax",
        "jmp {save_registers}",
        kernel_stack = sym SYSTEM_CALL_STACK,
        save_registers = sym save_registers,
    )
}

#[unsafe(naked)]
unsafe extern "sysv64" fn save_registers() -> ! {
    handle_frame!(handle_exception)
}

/// The one way back from every entry. Expects the stack pointer at an [`ExceptionFrame`] and
/// interrupts masked.
#[unsafe(naked)]
unsafe extern "sysv64" fn restore_registers() -> ! {
    naked_asm!(
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop r11",
        "pop r10",
        "pop r9",
        "pop r8",
        "pop rbp",
        "pop rdi",
        "pop rsi",
        "pop rdx",
        "pop rcx",
        "pop rbx",
        "pop rax",
        // The vector and the error code.
        "add rsp, 16",
        "iretq",
    )
}

/// Continues at `frame` as if it had just been interrupted there.
///
/// # Safety
/// Interrupts must be masked. The frame must lie on the current stack and describe a state that is
/// safe to go on from. Everything else on the stack is lost.
#[unsafe(naked)]
pub(super) unsafe extern "sysv64" fn resume(frame: *const ExceptionFrame) -> ! {
    naked_asm!(
        "mov rsp, rdi",
        "jmp {restore_registers}",
        restore_registers = sym restore_registers,
    )
}

/// Where `syscall` leads. The CPU has put the return address into rcx and the flags into r11, and
/// cleared the flags in [`super::control::CLEARED_FLAGS`], but it still uses the user's stack
/// pointer. Interrupts are masked, and every exception that can strike before the stack is switched
/// has a stack of its own.
#[unsafe(naked)]
pub(super) unsafe extern "sysv64" fn enter_by_system_call() -> ! {
    naked_asm!(
        "mov [rip + {user_stack_pointer}], rsp",
        "mov rsp, [rip + {kernel_stack}]",
        "push {user_data}",
        "push [rip + {user_stack_pointer}]",
        "push r11",
        "push {user_code}",
        "push rcx",
        "push 0",
        "push 0",
        "jmp {save_system_call_registers}",
        user_stack_pointer = sym USER_STACK_POINTER,
        kernel_stack = sym SYSTEM_CALL_STACK,
        user_data = const USER_DATA_SELECTOR,
        user_code = const USER_CODE_SELECTOR,
        save_system_call_registers = sym save_system_call_registers,
    )
}

#[unsafe(naked)]
unsafe extern "sysv64" fn save_system_call_registers() -> ! {
    handle_frame!(handle_system_call)
}

/// The caller's registers stay as they are, except for the result.
extern "sysv64" fn handle_system_call(frame: &mut ExceptionFrame) {
    enable_interrupts();
    let arguments = [frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9];
    frame.rax = syscall::dispatch(frame.rax, arguments);
    disable_interrupts();
    process::end_if_ordered();
}

/// An exception in ring 3 ends the process. In the kernel, every one is fatal but a page fault while
/// it copies user memory. These three are fatal anywhere, because they don't come from the program
/// or leave the machine in an unknown state.
extern "sysv64" fn handle_exception(frame: &mut ExceptionFrame) {
    let cr2: u64;
    // SAFETY: reading this register has no side effect.
    unsafe { asm!("mov {}, cr2", out(reg) cr2, options(nomem, nostack, preserves_flags)) };
    if matches!(frame.vector as usize, NMI | DOUBLE_FAULT | MACHINE_CHECK) {
        report(frame, cr2);
    }
    if frame.is_from_user() {
        process::end_by_exception(frame, cr2);
    }
    if !recover_copy(frame, cr2) {
        report(frame, cr2);
    }
}

fn report(frame: &ExceptionFrame, cr2: u64) -> ! {
    let cr3: u64;
    // SAFETY: as for cr2.
    unsafe { asm!("mov {}, cr3", out(reg) cr3, options(nomem, nostack, preserves_flags)) };
    log::report_exception(&Exception { frame, cr2, cr3 })
}

/// Every stub in [`interrupt_stubs`] starts at a multiple of this.
const STUB_SIZE: usize = 16;

/// The address that the gate of an interrupt vector, from [`VECTOR_COUNT`] up, leads to.
pub fn interrupt_entry_point(vector: usize) -> u64 {
    assert!((VECTOR_COUNT..GATE_COUNT).contains(&vector), "{vector} is no interrupt vector");
    let first = interrupt_stubs as *const () as usize;
    (first + (vector - VECTOR_COUNT) * STUB_SIZE) as u64
}

/// One stub for each interrupt vector. It pushes zero for the error code and the vector, with the
/// opcode of the second push spelled out because the assembler would take the symbol for a memory
/// operand.
#[unsafe(naked)]
unsafe extern "sysv64" fn interrupt_stubs() -> ! {
    naked_asm!(
        ".set interrupt_vector, {first}",
        ".rept {count}",
        ".balign {stub_size}",
        "push 0",
        ".byte 0x68",
        ".long interrupt_vector",
        "jmp {save_interrupted_registers}",
        ".set interrupt_vector, interrupt_vector + 1",
        ".endr",
        first = const VECTOR_COUNT,
        count = const GATE_COUNT - VECTOR_COUNT,
        stub_size = const STUB_SIZE,
        save_interrupted_registers = sym save_interrupted_registers,
    )
}

#[unsafe(naked)]
unsafe extern "sysv64" fn save_interrupted_registers() -> ! {
    handle_frame!(handle_interrupt)
}

/// Some CPUs let a program jump to a non-canonical address and take an interrupt before they notice.
/// `iretq` to there would fault in the kernel, so the program gets the exception here.
extern "sysv64" fn handle_interrupt(frame: &mut ExceptionFrame) {
    interrupts::dispatch(frame.vector);
    if !frame.is_from_user() {
        return;
    }
    if !frame.has_canonical_rip() {
        frame.vector = GENERAL_PROTECTION_FAULT as u64;
        process::end_by_exception(frame, 0);
    }
    process::end_if_ordered();
}
