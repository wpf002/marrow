//! Each function here causes one fatal fault.

use super::runner::announce;
use crate::{arch, log, memory};
use bootinfo::layout;
use core::arch::asm;
use core::hint::black_box;
use core::sync::atomic::AtomicU8;

/// The last page of the kernel stack range, far above every stack.
const UNMAPPED_ADDRESS: u64 = layout::FRAMEBUFFER_BASE - layout::PAGE_SIZE;

const RETURN_INSTRUCTION: u8 = 0xc3;
/// An atomic can change, so it lies in a writable data page.
static CODE_IN_DATA: AtomicU8 = AtomicU8::new(RETURN_INSTRUCTION);

pub fn read_unmapped_page(name: &str) {
    announce(name, UNMAPPED_ADDRESS);
    load_byte(UNMAPPED_ADDRESS);
}

pub fn write_to_text(name: &str) {
    rewrite_code_byte(name, text_address());
}

/// Writes to the same code through the direct map, whose entries have permissions of their own.
pub fn write_to_text_alias(name: &str) {
    let physical = memory::translate(text_address()).expect("the kernel runs from its text");
    rewrite_code_byte(name, memory::direct_map_address(physical));
}

fn text_address() -> u64 {
    write_to_text as fn(&str) as usize as u64
}

/// `target` must be the address of a byte of code.
fn rewrite_code_byte(name: &str, target: u64) {
    announce(name, target);
    // SAFETY: this puts back the byte that is already there, so the code stays intact even if the
    // page is writable.
    unsafe {
        asm!("mov {value}, [{target}]", "mov [{target}], {value}",
            target = in(reg) target, value = out(reg_byte) _,
            options(nostack, preserves_flags));
    }
}

pub fn execute_data(name: &str) {
    let target = CODE_IN_DATA.as_ptr();
    announce(name, target.expose_provenance() as u64);
    // SAFETY: the byte there is a return instruction, which is a complete function of this type.
    // If the page is executable it returns, otherwise the call faults.
    unsafe {
        let function = core::mem::transmute::<*mut u8, extern "sysv64" fn()>(target);
        function();
    }
}

/// Runs on the boot stack, so the first address it can't use is in that stack's guard page.
pub fn overflow_stack(name: &str) {
    announce(name, layout::KERNEL_STACKS_BASE);
    recurse(0);
}

fn recurse(depth: u64) -> u64 {
    let frame = black_box([depth; 16]);
    if depth == u64::MAX {
        return 0;
    }
    let deeper = recurse(depth + 1);
    deeper + black_box(frame)[0]
}

pub fn fault_without_handler(name: &str) {
    announce(name, UNMAPPED_ADDRESS);
    arch::shorten_interrupt_table();
    load_byte(UNMAPPED_ADDRESS);
}

pub fn raise_nmi(_name: &str) {
    arch::raise_nmi();
}

pub fn panic_with_locked_outputs(_name: &str) {
    log::with_outputs_locked(|| panic!("the outputs are locked"));
}

fn load_byte(address: u64) {
    // SAFETY: the byte is discarded. If the address is unmapped, the fault never returns here.
    unsafe {
        asm!("mov {}, [{}]", out(reg_byte) _, in(reg) address,
            options(readonly, nostack, preserves_flags));
    }
}
