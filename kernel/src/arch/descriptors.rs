//! Encodings of the descriptors that the CPU reads from the GDT and the IDT.

const PRESENT: u64 = 1 << 7;
/// The privilege level of a segment that ring 3 may use. Every other one belongs to ring 0.
const RING_3: u64 = 3 << 5;
const CODE_OR_DATA: u64 = 1 << 4;
const EXECUTABLE: u64 = 1 << 3;
/// Readable for code, writable for data.
const READ_WRITE: u64 = 1 << 1;
/// Set in advance, so that loading a selector doesn't write to the table.
const ACCESSED: u64 = 1 << 0;
const AVAILABLE_TASK_STATE: u64 = 0x9;
const INTERRUPT_GATE: u64 = 0xe;

const PAGE_GRANULARITY: u64 = 1 << 3;
const DEFAULT_32_BIT: u64 = 1 << 2;
const LONG_MODE_CODE: u64 = 1 << 1;

/// The CPU ignores base and limit of these in 64-bit mode. They cover everything.
pub const KERNEL_CODE: u64 = flat_segment(EXECUTABLE, PAGE_GRANULARITY | LONG_MODE_CODE);
pub const KERNEL_DATA: u64 = flat_segment(0, PAGE_GRANULARITY | DEFAULT_32_BIT);
pub const USER_CODE: u64 = flat_segment(RING_3 | EXECUTABLE, PAGE_GRANULARITY | LONG_MODE_CODE);
pub const USER_DATA: u64 = flat_segment(RING_3, PAGE_GRANULARITY | DEFAULT_32_BIT);

const fn flat_segment(kind: u64, flags: u64) -> u64 {
    const LIMIT_LOW: u64 = 0xffff;
    const LIMIT_HIGH: u64 = 0xf;
    let access = PRESENT | CODE_OR_DATA | READ_WRITE | ACCESSED | kind;
    LIMIT_LOW | access << 40 | LIMIT_HIGH << 48 | flags << 52
}

/// Two GDT slots describing the task state segment of `size` bytes at `base`.
pub const fn task_state(base: u64, size: u16) -> [u64; 2] {
    let limit = size as u64 - 1;
    let access = PRESENT | AVAILABLE_TASK_STATE;
    let low = limit | (base & 0xff_ffff) << 16 | access << 40 | (base >> 24 & 0xff) << 56;
    [low, base >> 32]
}

/// An IDT entry that calls `handler` with interrupts disabled. `stack` is a number from the
/// interrupt stack table, where 0 keeps the current stack.
pub const fn interrupt_gate(handler: u64, code_selector: u16, stack: u8) -> [u64; 2] {
    let access = PRESENT | INTERRUPT_GATE;
    let low = handler & 0xffff
        | (code_selector as u64) << 16
        | (stack as u64) << 32
        | access << 40
        | (handler >> 16 & 0xffff) << 48;
    [low, handler >> 32]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_segments_have_their_architectural_values() {
        assert_eq!(KERNEL_CODE, 0x00af_9b00_0000_ffff);
        assert_eq!(KERNEL_DATA, 0x00cf_9300_0000_ffff);
        assert_eq!(USER_CODE, 0x00af_fb00_0000_ffff);
        assert_eq!(USER_DATA, 0x00cf_f300_0000_ffff);
    }

    #[test]
    fn a_task_state_descriptor_splits_its_base() {
        let descriptor = task_state(0x1234_5678_9abc_def0, 104);
        assert_eq!(descriptor, [0x9a00_89bc_def0_0067, 0x1234_5678]);
    }

    #[test]
    fn an_interrupt_gate_splits_its_handler() {
        let gate = interrupt_gate(0x1234_5678_9abc_def0, 0x08, 3);
        assert_eq!(gate, [0x9abc_8e03_0008_def0, 0x1234_5678]);
        assert_eq!(interrupt_gate(0, 0, 0), [0x0000_8e00_0000_0000, 0]);
    }
}
