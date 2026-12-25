//! The kernel's GDT, task state segment and IDT, and the stacks for exceptions that can't trust
//! the current one.
//!
//! The tables consist of atomics because the CPU reads them, and marks the task state segment
//! busy in the GDT, behind the compiler's back.

use super::descriptors::{self, KERNEL_CODE, KERNEL_DATA, USER_CODE, USER_DATA};
use super::entry::{ENTRY_POINTS, interrupt_entry_point};
use super::exception::{DEBUG, DOUBLE_FAULT, MACHINE_CHECK, NMI, PAGE_FAULT};
use core::arch::asm;
use core::cell::UnsafeCell;
use core::mem::offset_of;
use core::sync::atomic::{AtomicU64, Ordering};

const NULL_SELECTOR: u16 = 0;
/// `syscall` takes the data segment from the slot after the code segment.
pub(super) const CODE_SELECTOR: u16 = 1 << 3;
pub(super) const DATA_SELECTOR: u16 = 2 << 3;
const TASK_STATE_SELECTOR: u16 = 3 << 3;
/// The lowest bits ask for ring 3.
pub(super) const USER_DATA_SELECTOR: u16 = 5 << 3 | 3;
pub(super) const USER_CODE_SELECTOR: u16 = 6 << 3 | 3;
/// Null, code, data, two slots for the task state segment, user data and user code.
const GDT_SLOTS: usize = 7;

/// Exceptions and interrupts.
pub const GATE_COUNT: usize = 256;

/// Numbers in the interrupt stack table, which starts at 1.
const DOUBLE_FAULT_STACK: u8 = 1;
const NMI_STACK: u8 = 2;
const PAGE_FAULT_STACK: u8 = 3;
const DEBUG_STACK: u8 = 4;
const MACHINE_CHECK_STACK: u8 = 5;

/// What the report of an exception needs at least.
pub const EXCEPTION_STACK_SIZE: usize = 16 * 1024;

static GDT: [AtomicU64; GDT_SLOTS] = [const { AtomicU64::new(0) }; GDT_SLOTS];
static IDT: [[AtomicU64; 2]; GATE_COUNT] = [const { [const { AtomicU64::new(0) }; 2] }; GATE_COUNT];
static TASK_STATE: TaskState = TaskState::new();
static DOUBLE_FAULT_MEMORY: ExceptionStack = ExceptionStack::new();
static NMI_MEMORY: ExceptionStack = ExceptionStack::new();
static PAGE_FAULT_MEMORY: ExceptionStack = ExceptionStack::new();
static DEBUG_MEMORY: ExceptionStack = ExceptionStack::new();
static MACHINE_CHECK_MEMORY: ExceptionStack = ExceptionStack::new();

/// The segment itself starts at `reserved_start`. Its 64-bit fields lie at offsets that are 4 more
/// than a multiple of 8, so `padding` aligns them, which makes replacing a stack one atomic store.
#[repr(C, align(8))]
struct TaskState {
    padding: u32,
    reserved_start: u32,
    /// The stacks for entries into ring 0, 1 and 2 from a ring with a higher number.
    privilege_stacks: [AtomicU64; 3],
    reserved_middle: u64,
    interrupt_stacks: [AtomicU64; 7],
    reserved_end: [u16; 5],
    /// Equal to the segment size, which means that there is no I/O permission map.
    io_map_offset: u16,
}

const TASK_STATE_START: usize = offset_of!(TaskState, reserved_start);
const TASK_STATE_SIZE: u16 = 104;

const _: () = {
    assert!(offset_of!(TaskState, privilege_stacks) - TASK_STATE_START == 4);
    assert!(offset_of!(TaskState, interrupt_stacks) - TASK_STATE_START == 36);
    assert!(offset_of!(TaskState, io_map_offset) - TASK_STATE_START == 102);
};

impl TaskState {
    const fn new() -> Self {
        Self {
            padding: 0,
            reserved_start: 0,
            privilege_stacks: [const { AtomicU64::new(0) }; 3],
            reserved_middle: 0,
            interrupt_stacks: [const { AtomicU64::new(0) }; 7],
            reserved_end: [0; 5],
            io_map_offset: TASK_STATE_SIZE,
        }
    }

    fn set_interrupt_stack(&self, number: u8, top: u64) {
        self.interrupt_stacks[usize::from(number) - 1].store(top, Ordering::Release);
    }

    #[cfg(feature = "guest-tests")]
    fn interrupt_stack(&self, number: u8) -> u64 {
        self.interrupt_stacks[usize::from(number) - 1].load(Ordering::Acquire)
    }
}

#[repr(C, align(16))]
struct ExceptionStack(UnsafeCell<[u8; EXCEPTION_STACK_SIZE]>);

// SAFETY: Rust code only takes the address. The contents belong to the one exception handler that
// runs on the stack.
unsafe impl Sync for ExceptionStack {}

impl ExceptionStack {
    const fn new() -> Self {
        Self(UnsafeCell::new([0; EXCEPTION_STACK_SIZE]))
    }

    fn top(&self) -> u64 {
        address_of(self) + EXCEPTION_STACK_SIZE as u64
    }
}

/// The addresses just above each stack.
pub struct ExceptionStackTops {
    pub double_fault: u64,
    pub nmi: u64,
    pub page_fault: u64,
    pub debug: u64,
    pub machine_check: u64,
}

/// Makes the CPU start at `top` when an exception or interrupt takes it from ring 3 to ring 0.
///
/// # Safety
/// While ring 3 code runs, `top` must be the 16-byte aligned upper end of a stack for the kernel
/// that nothing else uses.
pub(super) unsafe fn set_kernel_stack(top: u64) {
    TASK_STATE.privilege_stacks[0].store(top, Ordering::Release);
}

/// Makes the CPU switch to these stacks on the exceptions that may strike while the current stack
/// is unusable.
///
/// # Safety
/// Each address must be the upper end of its own mapped, writable stack of at least
/// [`EXCEPTION_STACK_SIZE`] bytes that nothing else uses for as long as it is set here.
pub unsafe fn set_exception_stacks(tops: &ExceptionStackTops) {
    TASK_STATE.set_interrupt_stack(DOUBLE_FAULT_STACK, tops.double_fault);
    TASK_STATE.set_interrupt_stack(NMI_STACK, tops.nmi);
    TASK_STATE.set_interrupt_stack(PAGE_FAULT_STACK, tops.page_fault);
    TASK_STATE.set_interrupt_stack(DEBUG_STACK, tops.debug);
    TASK_STATE.set_interrupt_stack(MACHINE_CHECK_STACK, tops.machine_check);
}

#[cfg(feature = "guest-tests")]
pub fn exception_stack_tops() -> ExceptionStackTops {
    ExceptionStackTops {
        double_fault: TASK_STATE.interrupt_stack(DOUBLE_FAULT_STACK),
        nmi: TASK_STATE.interrupt_stack(NMI_STACK),
        page_fault: TASK_STATE.interrupt_stack(PAGE_FAULT_STACK),
        debug: TASK_STATE.interrupt_stack(DEBUG_STACK),
        machine_check: TASK_STATE.interrupt_stack(MACHINE_CHECK_STACK),
    }
}

/// The operand of `lgdt` and `lidt`.
#[repr(C, packed)]
struct TablePointer {
    limit: u16,
    base: u64,
}

impl TablePointer {
    fn new<T>(entries: &'static [T]) -> Self {
        Self { limit: (size_of_val(entries) - 1) as u16, base: address_of(entries) }
    }
}

fn address_of<T: ?Sized>(value: &T) -> u64 {
    (&raw const *value).expose_provenance() as u64
}

/// Fills all tables and makes the CPU use them.
pub fn load() {
    let tops = ExceptionStackTops {
        double_fault: DOUBLE_FAULT_MEMORY.top(),
        nmi: NMI_MEMORY.top(),
        page_fault: PAGE_FAULT_MEMORY.top(),
        debug: DEBUG_MEMORY.top(),
        machine_check: MACHINE_CHECK_MEMORY.top(),
    };
    // SAFETY: these are separate statics in the kernel's writable data, used by nothing else.
    unsafe { set_exception_stacks(&tops) };
    fill_gdt();
    fill_idt();
    // SAFETY: the GDT is complete and static, so the selectors stay valid.
    unsafe { load_segments(&TablePointer::new(&GDT)) };
    // SAFETY: every gate leads to an entry point for its vector, through the code segment that is
    // loaded now, and the table is static.
    unsafe { load_idt(&TablePointer::new(&IDT)) };
}

fn fill_gdt() {
    let task_state_base = address_of(&TASK_STATE) + TASK_STATE_START as u64;
    let [low, high] = descriptors::task_state(task_state_base, TASK_STATE_SIZE);
    let descriptors: [u64; GDT_SLOTS] =
        [0, KERNEL_CODE, KERNEL_DATA, low, high, USER_DATA, USER_CODE];
    store_all(&GDT, &descriptors);
}

fn fill_idt() {
    for (vector, gate) in IDT.iter().enumerate() {
        let stack = match vector {
            DOUBLE_FAULT => DOUBLE_FAULT_STACK,
            NMI => NMI_STACK,
            PAGE_FAULT => PAGE_FAULT_STACK,
            DEBUG => DEBUG_STACK,
            MACHINE_CHECK => MACHINE_CHECK_STACK,
            _ => 0,
        };
        let handler = match ENTRY_POINTS.get(vector) {
            Some(&exception) => exception as usize as u64,
            None => interrupt_entry_point(vector),
        };
        store_all(gate, &descriptors::interrupt_gate(handler, CODE_SELECTOR, stack));
    }
}

fn store_all(slots: &[AtomicU64], values: &[u64]) {
    for (slot, &value) in slots.iter().zip(values) {
        slot.store(value, Ordering::Release);
    }
}

/// Loads the GDT, then every segment register and the task register from it.
///
/// # Safety
/// `gdt` must describe a table that is never freed, with flat ring 0 segments at the code and data
/// selectors and an available task state segment at its selector.
unsafe fn load_segments(gdt: &TablePointer) {
    // SAFETY: the caller vouches for the table. The far return only reloads CS and continues at
    // the next line, and flat segments leave every address as it was.
    unsafe {
        asm!(
            "lgdt [{gdt}]",
            "push {code}",
            "lea {next}, [rip + 2f]",
            "push {next}",
            "retfq",
            "2:",
            "mov ds, {data:x}",
            "mov es, {data:x}",
            "mov ss, {data:x}",
            "mov fs, {null:x}",
            "mov gs, {null:x}",
            "ltr {task_state:x}",
            gdt = in(reg) gdt,
            code = const CODE_SELECTOR,
            next = out(reg) _,
            data = in(reg) DATA_SELECTOR,
            null = in(reg) NULL_SELECTOR,
            task_state = in(reg) TASK_STATE_SELECTOR,
        );
    }
}

/// # Safety
/// `idt` must describe a table that is never freed and whose gates are valid.
unsafe fn load_idt(idt: &TablePointer) {
    // SAFETY: the caller vouches for the table.
    unsafe { asm!("lidt [{}]", in(reg) idt, options(readonly, nostack, preserves_flags)) }
}

/// Ends the interrupt table after the double fault gate, so that the CPU can't deliver exceptions
/// with a higher number and raises a double fault instead.
#[cfg(feature = "guest-tests")]
pub fn shorten_interrupt_table() {
    // SAFETY: this is the start of the table that `load` filled.
    unsafe { load_idt(&TablePointer::new(&IDT[..=DOUBLE_FAULT])) };
}
