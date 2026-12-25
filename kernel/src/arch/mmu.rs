//! CPU state that memory protection depends on.

use core::arch::asm;
use core::arch::x86_64::{__cpuid, __cpuid_count};
use core::fmt;

const EXTENDED_LEAF_LIMIT: u32 = 0x8000_0000;
const EXTENDED_FEATURE_LEAF: u32 = 0x8000_0001;
const STRUCTURED_FEATURE_LEAF: u32 = 7;
/// In `edx` of the extended feature leaf.
const FEATURE_NO_EXECUTE: u32 = 1 << 20;
/// In `ebx` of the structured feature leaf.
const FEATURE_SMEP: u32 = 1 << 7;
const FEATURE_SMAP: u32 = 1 << 20;
/// In `ecx` of the structured feature leaf.
const FEATURE_UMIP: u32 = 1 << 2;

pub(super) const EFER: u32 = 0xc000_0080;
pub(super) const EFER_NO_EXECUTE_ENABLE: u64 = 1 << 11;
const CR0_WRITE_PROTECT: u64 = 1 << 16;
const CR3_ADDRESS_MASK: u64 = 0x000f_ffff_ffff_f000;
const CR4_UMIP: u64 = 1 << 11;
const CR4_SMEP: u64 = 1 << 20;
const CR4_SMAP: u64 = 1 << 21;

/// The protections that depend on the CPU model, with their `CR4` bits. `WP` and `NXE` are always
/// active, since [`enable_protections`] fails without them.
const OPTIONAL_PROTECTIONS: [(&str, u64); 3] =
    [("SMEP", CR4_SMEP), ("SMAP", CR4_SMAP), ("UMIP", CR4_UMIP)];

/// Lists the active protections, as read back from the CPU.
#[derive(Clone, Copy)]
pub struct Protections {
    cr4: u64,
}

impl fmt::Display for Protections {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "WP NXE")?;
        OPTIONAL_PROTECTIONS
            .iter()
            .filter(|(_, bit)| self.cr4 & bit != 0)
            .try_for_each(|(name, _)| write!(formatter, " {name}"))
    }
}

/// Names a protection that the CPU lacks or that didn't stay on.
#[derive(Clone, Copy, Debug)]
pub struct MissingProtection(pub &'static str);

/// Turns on every protection the CPU has and checks that the bits stuck. Must run before tables
/// with no-execute entries are loaded.
pub fn enable_protections() -> Result<Protections, MissingProtection> {
    let has_no_execute = __cpuid(EXTENDED_LEAF_LIMIT).eax >= EXTENDED_FEATURE_LEAF
        && __cpuid(EXTENDED_FEATURE_LEAF).edx & FEATURE_NO_EXECUTE != 0;
    if !has_no_execute {
        return Err(MissingProtection("NXE"));
    }
    let supported = supported_cr4_protections();
    // SAFETY: the CPU has NXE and every CR4 bit in `supported`. The bits only take rights away:
    // the kernel doesn't rely on writing to read-only pages or on executing no-execute pages. It
    // touches user pages only in `user_copy`, which suspends SMAP.
    unsafe {
        write_model_specific_register(EFER, read_efer() | EFER_NO_EXECUTE_ENABLE);
        write_cr0(read_cr0() | CR0_WRITE_PROTECT);
        write_cr4(read_cr4() | supported);
        if supported & CR4_SMAP != 0 {
            // The alignment check flag would suspend SMAP. It belongs to whoever ran before.
            asm!("clac", options(nomem, nostack));
        }
    }
    if read_efer() & EFER_NO_EXECUTE_ENABLE == 0 {
        return Err(MissingProtection("NXE"));
    }
    if read_cr0() & CR0_WRITE_PROTECT == 0 {
        return Err(MissingProtection("WP"));
    }
    let cr4 = read_cr4();
    match OPTIONAL_PROTECTIONS.iter().find(|(_, bit)| supported & bit & !cr4 != 0) {
        Some((name, _)) => Err(MissingProtection(name)),
        None => Ok(Protections { cr4 }),
    }
}

/// True if ring 0 can access user pages only between `stac` and `clac`.
pub(super) fn is_user_access_prevented() -> bool {
    read_cr4() & CR4_SMAP != 0
}

fn supported_cr4_protections() -> u64 {
    if __cpuid(0).eax < STRUCTURED_FEATURE_LEAF {
        return 0;
    }
    let features = __cpuid_count(STRUCTURED_FEATURE_LEAF, 0);
    [
        (features.ebx & FEATURE_SMEP, CR4_SMEP),
        (features.ebx & FEATURE_SMAP, CR4_SMAP),
        (features.ecx & FEATURE_UMIP, CR4_UMIP),
    ]
    .iter()
    .filter(|(feature, _)| *feature != 0)
    .fold(0, |bits, (_, bit)| bits | bit)
}

/// Physical address of the root page table in use.
pub fn page_table_root() -> u64 {
    let value: u64;
    // SAFETY: reading CR3 has no side effects, and the kernel runs in ring 0.
    unsafe { asm!("mov {}, cr3", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value & CR3_ADDRESS_MASK
}

/// Switches to another address space and drops all TLB entries, none of which are global.
///
/// # Safety
/// `root` must be the physical address of a root table that maps everything in use, such as the
/// running code, the stack and all statics, to the same memory as before.
pub unsafe fn load_page_table_root(root: u64) {
    // SAFETY: the caller guarantees that execution can go on with the new tables. `nomem` is left
    // out so that writes to the tables are finished first.
    unsafe { asm!("mov cr3, {}", in(reg) root, options(nostack, preserves_flags)) };
}

/// Drops the TLB entry of one page.
pub fn flush_page(virtual_address: u64) {
    // SAFETY: `invlpg` only makes the CPU read the page tables again. `nomem` is left out so that
    // the table write before it is finished first.
    unsafe {
        asm!("invlpg [{}]", in(reg) virtual_address, options(nostack, preserves_flags));
    }
}

pub fn read_cr0() -> u64 {
    let value;
    // SAFETY: reading CR0 has no side effects, and the kernel runs in ring 0.
    unsafe { asm!("mov {}, cr0", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

/// # Safety
/// The new value must keep everything working that the kernel relies on.
pub(super) unsafe fn write_cr0(value: u64) {
    // SAFETY: the caller vouches for the value.
    unsafe { asm!("mov cr0, {}", in(reg) value, options(nostack, preserves_flags)) };
}

pub fn read_cr4() -> u64 {
    let value;
    // SAFETY: reading CR4 has no side effects, and the kernel runs in ring 0.
    unsafe { asm!("mov {}, cr4", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

/// # Safety
/// The CPU must support every bit set in `value`, and the new value must keep everything working
/// that the kernel relies on.
pub(super) unsafe fn write_cr4(value: u64) {
    // SAFETY: the caller vouches for the value.
    unsafe { asm!("mov cr4, {}", in(reg) value, options(nostack, preserves_flags)) };
}

fn read_efer() -> u64 {
    // SAFETY: every x86_64 CPU has EFER.
    unsafe { read_model_specific_register(EFER) }
}

/// # Safety
/// The CPU must have the register, and reading it must have no side effect.
pub unsafe fn read_model_specific_register(register: u32) -> u64 {
    let (high, low): (u32, u32);
    // SAFETY: the caller vouches for the register, and the kernel runs in ring 0.
    unsafe {
        asm!("rdmsr", in("ecx") register, out("edx") high, out("eax") low,
            options(nomem, nostack, preserves_flags));
    }
    u64::from(high) << u32::BITS | u64::from(low)
}

/// # Safety
/// The CPU must have the register, and the new value must keep everything working that the kernel
/// relies on.
pub(super) unsafe fn write_model_specific_register(register: u32, value: u64) {
    let (high, low) = ((value >> u32::BITS) as u32, value as u32);
    // SAFETY: the caller vouches for register and value.
    unsafe {
        asm!("wrmsr", in("ecx") register, in("edx") high, in("eax") low,
            options(nostack, preserves_flags));
    }
}
