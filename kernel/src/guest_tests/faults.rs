//! Each function here causes one fatal fault.

use super::runner::announce;
use super::threads_load;
use crate::log::Level;
use crate::memory::stack_slots;
use crate::task::{self, JoinHandle};
use crate::{arch, log, memory, time};
use bootinfo::layout;
use core::arch::asm;
use core::fmt;
use core::hint::{black_box, spin_loop};
use core::sync::atomic::AtomicU8;
use core::time::Duration;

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
    // An interrupt near the end would overflow the stack before `recurse` does.
    arch::disable_interrupts();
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

/// Panics with too little stack left to report it, so the report itself overflows the stack.
pub fn panic_without_stack(name: &str) {
    /// Enough for `report_panic` to start, too little for formatting. In the current build, that
    /// holds from 224 to at least 416 bytes. Outside that range the test fails.
    const REMAINING_BYTES: u64 = 320;
    announce(name, layout::KERNEL_STACKS_BASE);
    // An interrupt would not fit on the rest of the stack.
    arch::disable_interrupts();
    // SAFETY: the new stack pointer is aligned and inside the boot stack. What that overwrites is
    // never used again, because `panic_at_stack_end` doesn't return.
    unsafe {
        asm!("mov rsp, {stack}", "call {function}",
            stack = in(reg) layout::BOOT_STACK_BOTTOM + REMAINING_BYTES,
            function = sym panic_at_stack_end,
            options(noreturn));
    }
}

extern "sysv64" fn panic_at_stack_end() -> ! {
    panic!("no stack left")
}

pub fn fault_without_handler(name: &str) {
    announce(name, UNMAPPED_ADDRESS);
    // The table loses the timer's gate as well.
    arch::disable_interrupts();
    arch::shorten_interrupt_table();
    load_byte(UNMAPPED_ADDRESS);
}

pub fn raise_nmi(_name: &str) {
    arch::raise_nmi();
}

/// The host sends the NMI once it has seen this line.
pub fn wait_for_nmi(name: &str) {
    log::write(Level::Test, format_args!("{name}: waiting"));
    arch::halt_forever();
}

pub fn panic_with_locked_outputs(_name: &str) {
    log::with_outputs_locked(|| panic!("the outputs are locked"));
}

/// Overflows the stack of a thread while other threads run.
pub fn overflow_thread_stack(_name: &str) {
    spawn_or_panic("spinner", || {
        loop {
            spin_loop();
        }
    });
    let overflowing = spawn_or_panic("overflowing", || {
        let position = 0_u8;
        let address = (&raw const position).addr() as u64;
        let guard_page = address - (address - layout::KERNEL_STACKS_BASE) % stack_slots::SLOT_SIZE;
        announce("thread-stack-overflow", guard_page);
        recurse(0);
    });
    overflowing.join();
}

/// Panics in one thread while others log. Their lines may come only before the report, although
/// writing it takes several time slices.
pub fn panic_in_thread(_name: &str) {
    const LOGGERS: usize = 3;
    /// Leaves time for some lines.
    const DELAY: Duration = Duration::from_millis(200);
    spawn_or_panic("panicking", || {
        task::sleep(DELAY);
        panic!("a thread {}gives up", SlowText);
    });
    threads_load::log_forever(LOGGERS);
}

/// Empty text that takes longer to format than a time slice.
struct SlowText;

impl fmt::Display for SlowText {
    fn fmt(&self, _: &mut fmt::Formatter) -> fmt::Result {
        const DURATION: Duration = Duration::from_millis(50);
        let end = time::now() + DURATION;
        while time::now() < end {
            spin_loop();
        }
        Ok(())
    }
}

fn spawn_or_panic(name: &'static str, entry: fn()) -> JoinHandle {
    match task::spawn(name, entry) {
        Ok(handle) => handle,
        Err(error) => panic!("{name}: {error}"),
    }
}

fn load_byte(address: u64) {
    // SAFETY: the byte is discarded. If the address is unmapped, the fault never returns here.
    unsafe {
        asm!("mov {}, [{}]", out(reg_byte) _, in(reg) address,
            options(readonly, nostack, preserves_flags));
    }
}
