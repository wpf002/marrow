//! Tests of interrupt entry, stray interrupts and the ban on the FPU.

use super::time::enable_interrupts;
use crate::arch::apic;
use crate::arch::exception::VECTOR_COUNT;
use crate::interrupts::{SPURIOUS_VECTOR, TIMER_VECTOR, spurious_count, stray_count};
use crate::time::pm_timer;
use crate::{arch, error, time};
use core::arch::{asm, naked_asm};

/// Two vectors that nothing uses, in a lower and a higher priority class than the timer's.
const LOW_STRAY_VECTOR: u8 = 0x50;
const HIGH_STRAY_VECTOR: u8 = 0xf0;
const _: () = assert!(
    LOW_STRAY_VECTOR >> 4 < TIMER_VECTOR >> 4 && HIGH_STRAY_VECTOR >> 4 > TIMER_VECTOR >> 4
);

pub fn interrupts() -> bool {
    enable_interrupts();
    let checks = [
        ("software interrupts", check_software_interrupts as fn() -> Result<(), &'static str>),
        ("a stray low interrupt", || check_sent_interrupt(LOW_STRAY_VECTOR)),
        ("a stray high interrupt", || check_sent_interrupt(HIGH_STRAY_VECTOR)),
        ("registers", check_registers),
    ];
    for (name, check) in checks {
        if let Err(failure) = check().and_then(|()| check_ticks()) {
            error!("interrupts: {name}: {failure}");
            return false;
        }
    }
    true
}

fn check_software_interrupts() -> Result<(), &'static str> {
    let (stray, spurious) = (stray_count(), spurious_count());
    arch::raise_interrupt::<LOW_STRAY_VECTOR>();
    arch::raise_interrupt::<HIGH_STRAY_VECTOR>();
    if stray_count() != stray + 2 {
        return Err("the stray vectors were not counted");
    }
    arch::raise_interrupt::<SPURIOUS_VECTOR>();
    if spurious_count() != spurious + 1 || stray_count() != stray + 2 {
        return Err("the spurious vector was not counted");
    }
    Ok(())
}

/// Sends the interrupt through the local APIC, which then waits for its end.
fn check_sent_interrupt(vector: u8) -> Result<(), &'static str> {
    let local_apic = apic::current().ok_or("no local APIC")?;
    let before = stray_count();
    if !local_apic.send_to_self(vector) {
        return Err("the local APIC did not send it");
    }
    wait_for(|| stray_count() != before)?;
    if stray_count() != before + 1 {
        return Err("it arrived more than once");
    }
    Ok(())
}

/// Interrupts must go on, which they don't if one was never ended.
fn check_ticks() -> Result<(), &'static str> {
    const TICKS: u64 = 3;
    if (VECTOR_COUNT as u8..=u8::MAX).any(apic::is_in_service) {
        return Err("an interrupt is still in service");
    }
    let start = time::ticks();
    wait_for(|| time::ticks() >= start + TICKS).map_err(|_| "ticks stopped")
}

fn check_registers() -> Result<(), &'static str> {
    const ROUNDS: u64 = 10_000;
    const TICKS: u64 = 10;
    let (start_ticks, start_stray) = (time::ticks(), stray_count());
    let mut rounds = 0;
    let mut intact = true;
    // The ticks in between interrupt the comparisons at arbitrary points.
    wait_for(|| {
        rounds += ROUNDS;
        intact = registers_survive(ROUNDS) == 1;
        !intact || time::ticks() >= start_ticks + TICKS
    })?;
    if !intact {
        return Err("an interrupt changed one");
    }
    if stray_count() != start_stray + rounds {
        return Err("an interrupt got lost");
    }
    Ok(())
}

/// Polls until the condition holds, for at most ten seconds of the reference clock.
fn wait_for(mut condition: impl FnMut() -> bool) -> Result<(), &'static str> {
    const LIMIT_COUNTS: u64 = 10 * pm_timer::FREQUENCY;
    const STEP_COUNTS: u64 = 100;
    let reference = time::reference_clock().ok_or("no reference clock")?;
    let mut waited = 0;
    while !condition() {
        if waited > LIMIT_COUNTS {
            return Err("nothing happened in time");
        }
        waited += reference
            .wait(reference.read(), STEP_COUNTS)
            .map_err(|_| "the reference clock is stuck")?;
    }
    Ok(())
}

/// Every register gets its own value, with all upper bits set.
macro_rules! fill {
    ($register:literal, $number:literal) => {
        concat!("mov ", $register, ", -0x5a5a5a", $number)
    };
}

macro_rules! compare {
    ($register:literal, $number:literal) => {
        concat!("cmp ", $register, ", -0x5a5a5a", $number, "\njne 3f")
    };
}

/// Raises an interrupt in each round and returns 1 if all general registers and the direction flag
/// kept their values, otherwise 0 after the round in which one changed.
#[unsafe(naked)]
extern "sysv64" fn registers_survive(rounds: u64) -> u64 {
    naked_asm!(
        "push rbx",
        "push rbp",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "push rdi",
        fill!("rax", "01"),
        fill!("rbx", "02"),
        fill!("rcx", "03"),
        fill!("rdx", "04"),
        fill!("rsi", "05"),
        fill!("rdi", "06"),
        fill!("rbp", "07"),
        fill!("r8", "08"),
        fill!("r9", "09"),
        fill!("r10", "10"),
        fill!("r11", "11"),
        fill!("r12", "12"),
        fill!("r13", "13"),
        fill!("r14", "14"),
        fill!("r15", "15"),
        "std",
        "2:",
        "int {vector}",
        compare!("rax", "01"),
        compare!("rbx", "02"),
        compare!("rcx", "03"),
        compare!("rdx", "04"),
        compare!("rsi", "05"),
        compare!("rdi", "06"),
        compare!("rbp", "07"),
        compare!("r8", "08"),
        compare!("r9", "09"),
        compare!("r10", "10"),
        compare!("r11", "11"),
        compare!("r12", "12"),
        compare!("r13", "13"),
        compare!("r14", "14"),
        compare!("r15", "15"),
        "pushfq",
        "test qword ptr [rsp], {direction_flag}",
        "lea rsp, [rsp + 8]",
        "jz 3f",
        "dec qword ptr [rsp]",
        "jnz 2b",
        "mov eax, 1",
        "jmp 4f",
        "3:",
        "xor eax, eax",
        "4:",
        "cld",
        "pop rdi",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbp",
        "pop rbx",
        "ret",
        vector = const LOW_STRAY_VECTOR,
        direction_flag = const 1 << 10,
    )
}

pub fn use_fpu(_name: &str) {
    // SAFETY: this only clears `xmm0`, which no compiled code uses. It is meant to fault.
    unsafe { asm!("xorps xmm0, xmm0", options(nomem, nostack, preserves_flags)) };
}
