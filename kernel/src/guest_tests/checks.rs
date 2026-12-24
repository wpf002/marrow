//! Tests that inspect the running kernel and return.

use crate::{arch, error};
use core::arch::asm;

/// Checks what `arch::init` left in the segment registers and the legacy interrupt controllers.
pub fn cpu_tables() -> bool {
    const FIRST_PIC_MASK: u16 = 0x21;
    const SECOND_PIC_MASK: u16 = 0xa1;
    let (cs, ss, ds, es, fs, gs, tr): (u16, u16, u16, u16, u16, u16, u16);
    // SAFETY: reading selectors has no side effect.
    unsafe {
        asm!("mov {:x}, cs", "mov {:x}, ss", "mov {:x}, ds", "mov {:x}, es", "mov {:x}, fs",
            "mov {:x}, gs", "str {:x}",
            out(reg) cs, out(reg) ss, out(reg) ds, out(reg) es, out(reg) fs, out(reg) gs,
            out(reg) tr, options(nomem, nostack, preserves_flags));
    }
    // SAFETY: in this state the ports return the mask registers, and reading those changes nothing.
    let masks = unsafe { [arch::read_port(FIRST_PIC_MASK), arch::read_port(SECOND_PIC_MASK)] };
    let checks = [
        ("cs", cs, 0x08),
        ("ss", ss, 0x10),
        ("ds", ds, 0x10),
        ("es", es, 0x10),
        ("fs", fs, 0),
        ("gs", gs, 0),
        ("tr", tr, 0x18),
        ("first PIC mask", masks[0].into(), 0xff),
        ("second PIC mask", masks[1].into(), 0xff),
    ];
    let mut all_hold = true;
    for (name, actual, expected) in checks {
        if actual != expected {
            error!("cpu-tables: {name} is {actual:#x}, not {expected:#x}");
            all_hold = false;
        }
    }
    all_hold
}
