//! Fills registers with known values and checks that they survive losing the CPU.

use crate::arch::{self, context};
use crate::error;
use crate::memory::stack::KernelStack;
use core::arch::naked_asm;

/// All general registers but rsp, then RFLAGS, in the order in which [`hold`] leaves them on the
/// stack.
const NAMES: [&str; 16] = [
    "r15", "r14", "r13", "r12", "r11", "r10", "r9", "r8", "rbp", "rdi", "rsi", "rdx", "rcx", "rbx",
    "rax", "rflags",
];
const FLAGS_INDEX: usize = 15;
type Registers = [u64; NAMES.len()];

/// Carry, parity, auxiliary carry, zero, sign, direction and overflow. Interrupt handlers must
/// clear the direction flag for themselves and restore it.
const TESTED_FLAGS: u64 = 0xcd5;
/// RFLAGS with interrupts enabled and nothing else set but the bit that always is.
const PLAIN_FLAGS: u64 = 0x202;

/// Differs in every byte between threads, rounds and registers that are near each other.
fn pattern(thread: u64, round: u64, index: usize) -> u64 {
    (thread * 0x10_0000 + round * 0x100 + index as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

/// Holds patterns in every register for a while. Returns false and logs which one changed, if one
/// did.
pub fn survive_a_while(thread: u64, round: u64) -> bool {
    let mut expected: Registers = core::array::from_fn(|index| pattern(thread, round, index));
    expected[FLAGS_INDEX] = PLAIN_FLAGS | expected[FLAGS_INDEX] & TESTED_FLAGS;
    let mut actual: Registers = [0; NAMES.len()];
    // SAFETY: both pointers are valid for the call.
    unsafe { hold(&expected, &mut actual) };
    check(&expected, &actual, &NAMES)
}

fn check(expected: &[u64], actual: &[u64], names: &[&str]) -> bool {
    let changed = (0..names.len()).find(|&index| expected[index] != actual[index]);
    if let Some(index) = changed {
        error!(
            "register-preservation: {} changed from {:#x} to {:#x}",
            names[index], expected[index], actual[index]
        );
    }
    changed.is_none()
}

/// Loads all registers from `expected`, runs instructions that leave them as they are, and stores the
/// registers in `actual`.
#[unsafe(naked)]
unsafe extern "sysv64" fn hold(expected: *const Registers, actual: *mut Registers) {
    naked_asm!(
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "push rsi",
        "push [rdi + 120]",
        "popfq",
        "mov r15, [rdi]",
        "mov r14, [rdi + 8]",
        "mov r13, [rdi + 16]",
        "mov r12, [rdi + 24]",
        "mov r11, [rdi + 32]",
        "mov r10, [rdi + 40]",
        "mov r9, [rdi + 48]",
        "mov r8, [rdi + 56]",
        "mov rbp, [rdi + 64]",
        "mov rsi, [rdi + 80]",
        "mov rdx, [rdi + 88]",
        "mov rcx, [rdi + 96]",
        "mov rbx, [rdi + 104]",
        "mov rax, [rdi + 112]",
        "mov rdi, [rdi + 72]",
        // Long enough that almost every tick arrives here. The emulator would skip mere `nop`s.
        ".rept 4096",
        "push rax",
        "pop rax",
        ".endr",
        "pushfq",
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
        "cld",
        "mov rsi, rsp",
        "mov rdi, [rsp + 128]",
        "mov ecx, 16",
        "rep movsq",
        "add rsp, 136",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
    )
}

/// The registers that a function call preserves.
const PRESERVED_NAMES: [&str; 6] = ["rbx", "rbp", "r12", "r13", "r14", "r15"];
type PreservedRegisters = [u64; PRESERVED_NAMES.len()];

/// What the partner of [`survive_direct_switches`] gets.
struct Partner {
    patterns: PreservedRegisters,
}

/// Switches to another stack and back, without the scheduler, whose own code might save a register
/// that the switch loses. Both sides hold patterns of their own.
pub fn survive_direct_switches() -> bool {
    const ROUNDS: usize = 3;
    const STACK_PAGES: u64 = 4;
    let stack = match KernelStack::allocate(STACK_PAGES) {
        Ok(stack) => stack,
        Err(error) => {
            error!("register-preservation: {error}");
            return false;
        }
    };
    let expected: PreservedRegisters = core::array::from_fn(|index| pattern(8, 0, index));
    let partner = Partner { patterns: core::array::from_fn(|index| pattern(9, 0, index)) };

    arch::disable_interrupts();
    // SAFETY: the stack is new, and `answer_switches` reads the argument in place.
    let mut partner_stack =
        unsafe { context::prepare_stack(stack.top(), partner, answer_switches) };
    let mut is_intact = true;
    for _ in 0..ROUNDS {
        let mut actual = expected;
        // SAFETY: interrupts are masked. The stack pointer comes from `prepare_stack` or from the
        // last switch, and the stack is mapped until the end of this function.
        partner_stack = unsafe { switch_holding(&mut actual, partner_stack) };
        is_intact &= check(&expected, &actual, &PRESERVED_NAMES);
    }
    arch::enable_interrupts();
    is_intact
}

/// Switches back whenever it is switched to, with other values in the registers. Its last switch
/// never returns.
extern "sysv64" fn answer_switches(partner: *mut Partner, stack_pointer: u64) -> ! {
    let mut other_stack = stack_pointer;
    loop {
        // SAFETY: `prepare_stack` wrote the argument, and it stays there.
        let mut patterns = unsafe { (*partner).patterns };
        // SAFETY: interrupts are masked, and the other side is stopped in its own switch.
        other_stack = unsafe { switch_holding(&mut patterns, other_stack) };
        // SAFETY: as above.
        let expected = unsafe { &(*partner).patterns };
        assert!(patterns == *expected, "a switch changed a register of the other stack");
    }
}

/// Calls [`context::switch`] with `registers` in the registers that it must preserve, and stores
/// what they contain afterwards. Returns what `switch` does.
///
/// # Safety
/// As for [`context::switch`].
#[unsafe(naked)]
unsafe extern "sysv64" fn switch_holding(
    registers: *mut PreservedRegisters,
    stack_pointer: u64,
) -> u64 {
    naked_asm!(
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        // Also aligns the stack for the call.
        "push rdi",
        "mov rbx, [rdi]",
        "mov rbp, [rdi + 8]",
        "mov r12, [rdi + 16]",
        "mov r13, [rdi + 24]",
        "mov r14, [rdi + 32]",
        "mov r15, [rdi + 40]",
        "mov rdi, rsi",
        "call {switch}",
        "pop rdi",
        "mov [rdi], rbx",
        "mov [rdi + 8], rbp",
        "mov [rdi + 16], r12",
        "mov [rdi + 24], r13",
        "mov [rdi + 32], r14",
        "mov [rdi + 40], r15",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
        switch = sym context::switch,
    )
}
