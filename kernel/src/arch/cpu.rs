//! x86_64 instructions that have no Rust equivalent.

use core::arch::asm;

/// Reads a byte from an I/O port.
///
/// # Safety
/// Reading the port must have no side effect that breaks memory safety or another driver.
pub unsafe fn read_port(port: u16) -> u8 {
    let value: u8;
    // SAFETY: `in` touches no memory, and the caller vouches for the device's reaction.
    unsafe {
        asm!("in al, dx", in("dx") port, out("al") value,
            options(nomem, nostack, preserves_flags));
    }
    value
}

/// Writes a byte to an I/O port.
///
/// # Safety
/// Writing `value` to the port must not break memory safety or another driver.
pub unsafe fn write_port(port: u16, value: u8) {
    // SAFETY: `out` touches no memory itself, and the caller vouches for the device's reaction.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value,
            options(nomem, nostack, preserves_flags));
    }
}

/// Writes two bytes to an I/O port.
///
/// # Safety
/// As for [`write_port`].
#[cfg(feature = "guest-tests")]
pub unsafe fn write_port_u16(port: u16, value: u16) {
    // SAFETY: as for `write_port`.
    unsafe {
        asm!("out dx, ax", in("dx") port, in("ax") value,
            options(nomem, nostack, preserves_flags));
    }
}

/// Enters the NMI handler through a software interrupt.
#[cfg(feature = "guest-tests")]
pub fn raise_nmi() {
    // SAFETY: the vector has a gate in the kernel's interrupt table and its handler runs on a stack
    // of its own.
    unsafe { asm!("int 2") }
}

/// Only for code whose interrupts can be handled: the interrupt table is loaded and no lock is held.
pub fn enable_interrupts() {
    // SAFETY: every vector has a gate, and handlers leave the interrupted state as it was. `nomem`
    // is left out so that the compiler doesn't move memory accesses across it.
    unsafe { asm!("sti", options(nostack)) }
}

pub fn are_interrupts_enabled() -> bool {
    const INTERRUPT_FLAG: u64 = 1 << 9;
    let flags: u64;
    // SAFETY: this only reads the flags, through a push that is popped again.
    unsafe { asm!("pushfq", "pop {}", out(reg) flags, options(nomem, preserves_flags)) };
    flags & INTERRUPT_FLAG != 0
}

/// Enables interrupts and halts until one has been handled. Nothing can be missed in between,
/// because `sti` takes effect only after the next instruction.
pub fn wait_for_interrupt() {
    // SAFETY: as for `enable_interrupts`, and `hlt` only waits.
    unsafe { asm!("sti", "hlt", options(nostack)) }
}

pub fn disable_interrupts() {
    // SAFETY: masking interrupts can't break memory safety. `nomem` is left out so that the
    // compiler doesn't move memory accesses across it.
    unsafe { asm!("cli", options(nostack)) }
}

/// Stops the CPU for good. An NMI wakes it, so it halts in a loop.
pub fn halt_forever() -> ! {
    disable_interrupts();
    loop {
        // SAFETY: `hlt` only waits for the next interrupt.
        unsafe { asm!("hlt", options(nomem, nostack, preserves_flags)) }
    }
}
