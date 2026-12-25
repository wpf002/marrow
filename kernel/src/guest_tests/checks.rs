//! Tests that inspect the running kernel and return.

use crate::arch::{control, mmu};
use crate::memory::{self, stress};
use crate::{arch, error};
use bootinfo::layout;
use core::arch::asm;
use core::ptr::with_exposed_provenance;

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
    all_hold & has_known_control_state()
}

/// Checks the control state that decides what ring 3 can do. None of it may come from the firmware.
fn has_known_control_state() -> bool {
    /// PAE, FXSAVE, SSE exceptions, UMIP, SMEP and SMAP.
    const CR4: u64 = 1 << 5 | 1 << 9 | 1 << 10 | 1 << 11 | 1 << 20 | 1 << 21;
    const CR4_MACHINE_CHECK: u64 = 1 << 6;
    /// Alignment mask, write protection, numeric error, task switched, emulation and monitoring.
    const CR0_TESTED: u64 = 1 << 18 | 1 << 16 | 1 << 5 | 1 << 3 | 1 << 2 | 1 << 1;
    const CR0: u64 = 1 << 16 | 1 << 5 | 1 << 3 | 1 << 1;
    /// I/O privilege level, nested task and alignment check.
    const FLAGS_TESTED: u64 = 1 << 18 | 1 << 14 | 3 << 12;
    /// System calls, long mode enabled and active, no-execute.
    const EFER: u64 = 1 << 0 | 1 << 8 | 1 << 10 | 1 << 11;
    let (local_table, breakpoints, flags): (u16, u64, u64);
    // SAFETY: reading these has no side effect.
    unsafe {
        asm!("sldt {:x}", "mov {}, dr7", "pushfq", "pop {}",
            out(reg) local_table, out(reg) breakpoints, out(reg) flags, options(nomem));
    }
    // SAFETY: every x86_64 CPU has these registers, and reading them has no side effect.
    let register = |number| unsafe { mmu::read_model_specific_register(number) };
    let checks = [
        ("cr4", mmu::read_cr4() & !CR4_MACHINE_CHECK, CR4),
        ("cr0", mmu::read_cr0() & CR0_TESTED, CR0),
        ("ldtr", local_table.into(), 0),
        ("dr7", breakpoints, 0x400),
        ("rflags", flags & FLAGS_TESTED, 0),
        ("EFER", register(0xc000_0080), EFER),
        ("STAR", register(0xc000_0081), 0x08 << 32),
        ("SFMASK", register(control::SYSTEM_CALL_FLAG_MASK), control::CLEARED_FLAGS),
        ("SYSENTER_CS", register(0x174), 0),
        ("FS base", register(0xc000_0100), 0),
        ("GS base", register(0xc000_0101), 0),
        ("inactive GS base", register(0xc000_0102), 0),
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

/// Checks that every exception stack is mapped and has an unmapped page below it.
pub fn exception_stacks() -> bool {
    let tops = arch::exception_stack_tops();
    let stacks = [
        ("double fault", tops.double_fault),
        ("NMI", tops.nmi),
        ("page fault", tops.page_fault),
        ("debug", tops.debug),
        ("machine check", tops.machine_check),
    ];
    let mut all_hold = true;
    for (name, top) in stacks {
        let bottom = top - arch::EXCEPTION_STACK_SIZE as u64;
        let in_range = (layout::BOOT_STACK_TOP..layout::FRAMEBUFFER_BASE).contains(&bottom);
        let mapped = (bottom..top)
            .step_by(layout::PAGE_SIZE as usize)
            .all(|page| memory::translate(page).is_some());
        let guarded = memory::translate(bottom - layout::PAGE_SIZE).is_none();
        if !(in_range && mapped && guarded) {
            error!(
                "exception-stacks: {name} stack at {bottom:#x} is unmapped or has no guard page"
            );
            all_hold = false;
        }
    }
    all_hold
}

/// Checks that the root table in use maps nothing in the user half.
pub fn lower_half() -> bool {
    const LOWER_HALF_ENTRIES: usize = 256;
    let root = memory::direct_map_address(mmu::page_table_root());
    let entries = with_exposed_provenance::<u64>(root as usize);
    for index in 0..LOWER_HALF_ENTRIES {
        // SAFETY: a root table is a whole frame of 512 entries, and the direct map has every frame
        // that holds page tables. Only `memory` changes them, and it isn't running.
        let entry = unsafe { entries.add(index).read_volatile() };
        if entry != 0 {
            error!("lower-half: root entry {index} is {entry:#x}");
            return false;
        }
    }
    true
}

pub fn memory_stress() -> bool {
    stress::run().inspect_err(|failure| error!("memory-stress: {failure}")).is_ok()
}
