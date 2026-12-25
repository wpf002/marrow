//! Checks that a new program finds nothing but what the ABI promises in registers and memory.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use abi::layout::{MAP_START, PAGE_SIZE, STACK_BOTTOM, STACK_TOP};
    use core::arch::naked_asm;
    use core::mem::offset_of;
    use user::cpu_state::{CpuState, DEFAULT_FLAGS, GENERAL_COUNT, GENERAL_NAMES};
    use user::system;

    const RDI: usize = 5;
    /// `ds`, `es`, `fs` and `gs`.
    const SELECTOR_COUNT: usize = 4;

    static mut START: CpuState = CpuState::ZERO;
    static mut SELECTORS: [u16; SELECTOR_COUNT] = [u16::MAX; SELECTOR_COUNT];
    static mut ZEROED: [u8; 3 * PAGE_SIZE as usize] = [0; 3 * PAGE_SIZE as usize];

    /// Stores every register before anything can change it.
    // SAFETY: no other symbol in the program is called `_start`; the linker script names it as the
    // entry point.
    #[unsafe(no_mangle)]
    #[unsafe(naked)]
    extern "sysv64" fn _start() -> ! {
        naked_asm!(
            "mov [{start} + {general} + 8 * 0], rax",
            "mov [{start} + {general} + 8 * 1], rbx",
            "mov [{start} + {general} + 8 * 2], rcx",
            "mov [{start} + {general} + 8 * 3], rdx",
            "mov [{start} + {general} + 8 * 4], rsi",
            "mov [{start} + {general} + 8 * 5], rdi",
            "mov [{start} + {general} + 8 * 6], rbp",
            "mov [{start} + {general} + 8 * 7], r8",
            "mov [{start} + {general} + 8 * 8], r9",
            "mov [{start} + {general} + 8 * 9], r10",
            "mov [{start} + {general} + 8 * 10], r11",
            "mov [{start} + {general} + 8 * 11], r12",
            "mov [{start} + {general} + 8 * 12], r13",
            "mov [{start} + {general} + 8 * 13], r14",
            "mov [{start} + {general} + 8 * 14], r15",
            "mov [{start} + {general} + 8 * 15], rsp",
            "fxsave [{start}]",
            "mov [{selectors} + 0], ds",
            "mov [{selectors} + 2], es",
            "mov [{selectors} + 4], fs",
            "mov [{selectors} + 6], gs",
            "pushfq",
            "pop [{start} + {general} + 8 * 16]",
            "xor ebp, ebp",
            "call {main}",
            "ud2",
            start = sym START,
            selectors = sym SELECTORS,
            general = const offset_of!(CpuState, general),
            main = sym main,
        )
    }

    extern "sysv64" fn main(argument: u64) -> ! {
        // Before anything else uses that part of the stack.
        check_stack();
        // SAFETY: only `_start` writes to these, and it is done.
        let (start, selectors) = unsafe { (START, SELECTORS) };
        let mut expected = [0; GENERAL_COUNT];
        expected[RDI] = argument;
        for (index, name) in GENERAL_NAMES.iter().enumerate() {
            assert_eq!(start.general[index], expected[index], "{name}");
        }
        assert_eq!(start.stack_pointer, STACK_TOP);
        assert_eq!(start.flags, DEFAULT_FLAGS);
        assert_eq!(selectors, [0; SELECTOR_COUNT]);
        check_fpu(&start);
        assert_zero(&raw const ZEROED as u64, 3 * PAGE_SIZE, "zeroed data");
        let mapped = system::map(PAGE_SIZE).expect("one page is within the quota") as u64;
        assert!(mapped >= MAP_START);
        assert_zero(mapped, PAGE_SIZE, "mapped memory");
        system::exit(argument as i32)
    }

    fn check_stack() {
        /// More than the functions that have run so far use.
        const USED: u64 = 4 * PAGE_SIZE;
        assert_zero(STACK_BOTTOM, STACK_TOP - STACK_BOTTOM - USED, "the stack");
    }

    fn check_fpu(start: &CpuState) {
        const X87_CONTROL: u16 = 0x037f;
        const SIMD_CONTROL: u32 = 0x1f80;
        let clean = (X87_CONTROL, 0, 0, SIMD_CONTROL, [[0; 10]; 8], [0; 16]);
        assert_eq!(start.fpu.preserved(), clean);
        assert_eq!(start.fpu.last_instruction, [0; 9]);
    }

    fn assert_zero(address: u64, byte_length: u64, name: &str) {
        for word in (address..address + byte_length).step_by(size_of::<u64>()) {
            // SAFETY: the callers pass aligned memory of this program that nothing writes to.
            let value = unsafe { (word as *const u64).read_volatile() };
            assert_eq!(value, 0, "{name} at {word:#x}");
        }
    }
}

user::host_main!();
