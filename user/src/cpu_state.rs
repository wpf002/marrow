//! Fills all registers, lets something happen, and looks at them again.

use crate::random::Random;
use core::arch::naked_asm;
use core::mem::offset_of;

pub const GENERAL_COUNT: usize = 15;
/// In the order of [`CpuState::general`].
pub const GENERAL_NAMES: [&str; GENERAL_COUNT] = [
    "rax", "rbx", "rcx", "rdx", "rsi", "rdi", "rbp", "r8", "r9", "r10", "r11", "r12", "r13", "r14",
    "r15",
];
pub const RAX: usize = 0;
pub const RCX: usize = 2;
pub const R11: usize = 10;

/// The flags of a program that has touched none: interrupts are on, and one bit is always set.
pub const DEFAULT_FLAGS: u64 = 0x202;

/// What `fxsave` writes.
#[derive(Clone, Copy)]
#[repr(C, align(16))]
pub struct FpuState {
    pub control: u16,
    pub status: u16,
    pub tags: u8,
    reserved: u8,
    /// Some CPUs save the last instruction's code and pointers only after an error.
    pub last_instruction: [u16; 9],
    pub simd_control: u32,
    simd_control_mask: u32,
    /// The last 6 bytes of each are reserved.
    pub x87: [[u8; 16]; 8],
    pub vectors: [u128; 16],
    unused: [u8; 96],
}

const _: () = assert!(size_of::<FpuState>() == 512 && offset_of!(FpuState, simd_control) == 24);

impl FpuState {
    pub const ZERO: Self = Self {
        control: 0,
        status: 0,
        tags: 0,
        reserved: 0,
        last_instruction: [0; 9],
        simd_control: 0,
        simd_control_mask: 0,
        x87: [[0; 16]; 8],
        vectors: [0; 16],
        unused: [0; 96],
    };

    /// Everything that every CPU preserves.
    pub fn preserved(&self) -> (u16, u16, u8, u32, [[u8; 10]; 8], [u128; 16]) {
        let x87 = self.x87.map(|register| core::array::from_fn(|index| register[index]));
        (self.control, self.status, self.tags, self.simd_control, x87, self.vectors)
    }
}

#[derive(Clone, Copy)]
#[repr(C, align(16))]
pub struct CpuState {
    pub fpu: FpuState,
    pub general: [u64; GENERAL_COUNT],
    pub stack_pointer: u64,
    pub flags: u64,
}

impl CpuState {
    pub const ZERO: Self =
        Self { fpu: FpuState::ZERO, general: [0; GENERAL_COUNT], stack_pointer: 0, flags: 0 };

    /// Different values in every register. All errors stay masked.
    pub fn random(random: &mut Random) -> Self {
        const ALL_MASKED: u16 = 0x037f;
        const ROUNDING: u64 = 3 << 10;
        const STACK_TOP: u64 = 7 << 11;
        const SIMD_ALL_MASKED: u32 = 0x1f80;
        const SIMD_ROUNDING: u64 = 3 << 13;
        let mut state = Self::ZERO;
        state.general = core::array::from_fn(|_| random.next());
        state.stack_pointer = random.next();
        state.flags = DEFAULT_FLAGS;
        state.fpu.control = ALL_MASKED | (random.next() & ROUNDING) as u16;
        state.fpu.status = (random.next() & STACK_TOP) as u16;
        state.fpu.tags = random.next() as u8;
        state.fpu.simd_control = SIMD_ALL_MASKED | (random.next() & SIMD_ROUNDING) as u32;
        state.fpu.vectors =
            core::array::from_fn(|_| u128::from(random.next()) << 64 | u128::from(random.next()));
        for register in &mut state.fpu.x87 {
            let [value, exponent] = [random.next().to_le_bytes(), random.next().to_le_bytes()];
            register[..8].copy_from_slice(&value);
            register[8..10].copy_from_slice(&exponent[..2]);
        }
        state
    }

    /// Ends the program if anything differs but the general registers in `free` and the flags in
    /// `free_flags`.
    pub fn check_same(&self, after: &Self, free: &[usize], free_flags: u64) {
        for (index, name) in GENERAL_NAMES.iter().enumerate() {
            let (old, new) = (self.general[index], after.general[index]);
            assert!(old == new || free.contains(&index), "{name} was {old:#x} and is {new:#x}");
        }
        let (old, new) = (self.stack_pointer, after.stack_pointer);
        assert!(old == new, "rsp was {old:#x} and is {new:#x}");
        let (old, new) = (self.flags, after.flags);
        assert!((old ^ new) & !free_flags == 0, "the flags were {old:#x} and are {new:#x}");
        assert!(self.fpu.preserved() == after.fpu.preserved(), "the FPU state has changed");
    }
}

static mut BEFORE: CpuState = CpuState::ZERO;
static mut AFTER: CpuState = CpuState::ZERO;
static mut HOME_STACK: u64 = 0;
static mut SPIN_COUNT: u64 = 0;

/// Loads [`BEFORE`], runs the given instructions and stores [`AFTER`]. No register is free to
/// address memory, so everything lies in statics.
macro_rules! observer {
    ($name:ident: $($line:literal),+ $(; $operand:ident = sym $symbol:path)?) => {
        #[unsafe(naked)]
        unsafe extern "sysv64" fn $name() {
            naked_asm!(
                "push rbx", "push rbp", "push r12", "push r13", "push r14", "push r15", "pushfq",
                "mov [{home}], rsp",
                "fxrstor [{before}]",
                "push [{before} + {general} + 8 * 16]",
                "popfq",
                "mov rax, [{before} + {general} + 8 * 0]",
                "mov rbx, [{before} + {general} + 8 * 1]",
                "mov rcx, [{before} + {general} + 8 * 2]",
                "mov rdx, [{before} + {general} + 8 * 3]",
                "mov rsi, [{before} + {general} + 8 * 4]",
                "mov rdi, [{before} + {general} + 8 * 5]",
                "mov rbp, [{before} + {general} + 8 * 6]",
                "mov r8, [{before} + {general} + 8 * 7]",
                "mov r9, [{before} + {general} + 8 * 8]",
                "mov r10, [{before} + {general} + 8 * 9]",
                "mov r11, [{before} + {general} + 8 * 10]",
                "mov r12, [{before} + {general} + 8 * 11]",
                "mov r13, [{before} + {general} + 8 * 12]",
                "mov r14, [{before} + {general} + 8 * 13]",
                "mov r15, [{before} + {general} + 8 * 14]",
                "mov rsp, [{before} + {general} + 8 * 15]",
                $($line,)+
                "mov [{after} + {general} + 8 * 0], rax",
                "mov [{after} + {general} + 8 * 1], rbx",
                "mov [{after} + {general} + 8 * 2], rcx",
                "mov [{after} + {general} + 8 * 3], rdx",
                "mov [{after} + {general} + 8 * 4], rsi",
                "mov [{after} + {general} + 8 * 5], rdi",
                "mov [{after} + {general} + 8 * 6], rbp",
                "mov [{after} + {general} + 8 * 7], r8",
                "mov [{after} + {general} + 8 * 8], r9",
                "mov [{after} + {general} + 8 * 9], r10",
                "mov [{after} + {general} + 8 * 10], r11",
                "mov [{after} + {general} + 8 * 11], r12",
                "mov [{after} + {general} + 8 * 12], r13",
                "mov [{after} + {general} + 8 * 13], r14",
                "mov [{after} + {general} + 8 * 14], r15",
                "mov [{after} + {general} + 8 * 15], rsp",
                "mov rsp, [{home}]",
                "pushfq",
                "pop [{after} + {general} + 8 * 16]",
                "fxsave [{after}]",
                "popfq", "pop r15", "pop r14", "pop r13", "pop r12", "pop rbp", "pop rbx",
                "ret",
                home = sym HOME_STACK,
                before = sym BEFORE,
                after = sym AFTER,
                general = const offset_of!(CpuState, general),
                $($operand = sym $symbol,)?
            )
        }
    };
}

observer!(observe_call: "syscall");
// The return address is the first byte of the next page.
observer!(observe_call_at_page_end: "jmp 2f", ".p2align 12", ".fill 4094, 1, 0xcc", "2: syscall");
observer!(observe_spin: "2: dec qword ptr [{rounds}]", "jnz 2b"; rounds = sym SPIN_COUNT);

/// Flags that counting down changes.
pub const SPIN_FLAGS: u64 = 0x8d4;

/// What happens between filling the registers and looking at them.
#[derive(Clone, Copy)]
pub enum Event {
    Call,
    CallAtPageEnd,
    /// This many rounds of a loop.
    Spin(u64),
}

/// Returns the registers after the event.
///
/// # Safety
/// As for [`crate::system::syscall`], with the arguments in `before`. The trap flag must be clear,
/// and the FPU must accept its state.
pub unsafe fn observe(before: &CpuState, event: Event) -> CpuState {
    let (observer, rounds): (unsafe extern "sysv64" fn(), u64) = match event {
        Event::Call => (observe_call, 0),
        Event::CallAtPageEnd => (observe_call_at_page_end, 0),
        Event::Spin(rounds) => (observe_spin, rounds),
    };
    // SAFETY: a program has one thread, and nothing keeps a reference to these statics. The
    // observers restore what a call must preserve, and the caller answers for the rest.
    unsafe {
        BEFORE = *before;
        SPIN_COUNT = rounds;
        observer();
        AFTER
    }
}
