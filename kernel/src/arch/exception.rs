//! CPU exceptions: the state saved on entry and the report made from it.

use core::fmt;

/// Vectors 0 to 31 belong to the CPU.
pub const VECTOR_COUNT: usize = 32;
pub const DEBUG: usize = 1;
pub const NMI: usize = 2;
pub const DOUBLE_FAULT: usize = 8;
pub const GENERAL_PROTECTION_FAULT: usize = 13;
pub const PAGE_FAULT: usize = 14;
pub const MACHINE_CHECK: usize = 18;

const RESERVED: &str = "reserved";
const NAMES: [&str; VECTOR_COUNT] = [
    "divide error",
    "debug",
    "non-maskable interrupt",
    "breakpoint",
    "overflow",
    "bound range exceeded",
    "invalid opcode",
    "device not available",
    "double fault",
    RESERVED,
    "invalid TSS",
    "segment not present",
    "stack segment fault",
    "general protection fault",
    "page fault",
    RESERVED,
    "x87 floating point error",
    "alignment check",
    "machine check",
    "SIMD floating point error",
    "virtualization exception",
    "control protection exception",
    RESERVED,
    RESERVED,
    RESERVED,
    RESERVED,
    RESERVED,
    RESERVED,
    "hypervisor injection exception",
    "VMM communication exception",
    "security exception",
    RESERVED,
];

/// True if the CPU pushes an error code for this vector.
pub const fn has_error_code(vector: usize) -> bool {
    matches!(vector, 8 | 10..=14 | 17 | 21 | 29 | 30)
}

pub fn name(vector: u64) -> &'static str {
    usize::try_from(vector).ok().and_then(|vector| NAMES.get(vector)).unwrap_or(&RESERVED)
}

/// The stack contents after entry, lowest address first. For an exception or interrupt, the CPU
/// pushes the last five fields and for some vectors the error code; `entry` pushes the rest. For a
/// system call it pushes everything, with zero for vector and error code.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ExceptionFrame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub vector: u64,
    pub error_code: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

impl ExceptionFrame {
    /// True if the CPU ran in ring 3.
    pub const fn is_from_user(&self) -> bool {
        const PRIVILEGE_LEVEL: u64 = 3;
        self.cs & PRIVILEGE_LEVEL == PRIVILEGE_LEVEL
    }

    /// False if `iretq` would refuse to return to this frame.
    pub const fn has_canonical_rip(&self) -> bool {
        const UNUSED_BITS: u32 = 16;
        ((self.rip << UNUSED_BITS) as i64 >> UNUSED_BITS) as u64 == self.rip
    }
}

/// Displays as the lines of a panic report, without a final line break.
pub struct Exception<'a> {
    pub frame: &'a ExceptionFrame,
    pub cr2: u64,
    pub cr3: u64,
}

impl fmt::Display for Exception<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let frame = self.frame;
        let name = name(frame.vector);
        let error_code = frame.error_code;
        write!(
            formatter,
            "[panic] exception {} ({name}), error code {error_code:#x}",
            frame.vector
        )?;
        if frame.vector == PAGE_FAULT as u64 {
            write!(formatter, "\n[panic] page fault: {}", PageFaultCause(error_code))?;
        }
        let groups: [&[(&str, u64)]; 6] = [
            &[("cr2", self.cr2), ("cr3", self.cr3), ("rip", frame.rip)],
            &[("rsp", frame.rsp), ("rflags", frame.rflags), ("cs", frame.cs), ("ss", frame.ss)],
            &[("rax", frame.rax), ("rbx", frame.rbx), ("rcx", frame.rcx), ("rdx", frame.rdx)],
            &[("rsi", frame.rsi), ("rdi", frame.rdi), ("rbp", frame.rbp), ("r8", frame.r8)],
            &[("r9", frame.r9), ("r10", frame.r10), ("r11", frame.r11), ("r12", frame.r12)],
            &[("r13", frame.r13), ("r14", frame.r14), ("r15", frame.r15)],
        ];
        for group in groups {
            formatter.write_str("\n[panic]")?;
            for (register, value) in group {
                write!(formatter, " {register} {value:#018x}")?;
            }
        }
        Ok(())
    }
}

/// Decodes a page fault's error code.
struct PageFaultCause(u64);

impl fmt::Display for PageFaultCause {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        const PRESENT: u64 = 1 << 0;
        const WRITE: u64 = 1 << 1;
        const RESERVED_BIT: u64 = 1 << 3;
        const INSTRUCTION_FETCH: u64 = 1 << 4;
        let is_set = |flag| self.0 & flag != 0;
        let access = match () {
            () if is_set(INSTRUCTION_FETCH) => "execute from",
            () if is_set(WRITE) => "write to",
            () => "read from",
        };
        let page = match () {
            () if is_set(RESERVED_BIT) => "a page with a malformed table entry",
            () if is_set(PRESENT) => "a protected page",
            () => "an unmapped page",
        };
        write!(formatter, "{access} {page}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(vector: u64, error_code: u64) -> ExceptionFrame {
        ExceptionFrame {
            r15: 15,
            r14: 14,
            r13: 13,
            r12: 12,
            r11: 11,
            r10: 10,
            r9: 9,
            r8: 8,
            rbp: 0xb0,
            rdi: 0xd1,
            rsi: 0x51,
            rdx: 0xd0,
            rcx: 0xc0,
            rbx: 0xb1,
            rax: 0xa0,
            vector,
            error_code,
            rip: 0xffff_ffff_8000_1234,
            cs: 0x08,
            rflags: 0x46,
            rsp: 0xffff_d000_0002_0000,
            ss: 0x10,
        }
    }

    fn report(vector: u64, error_code: u64) -> String {
        let frame = frame(vector, error_code);
        Exception { frame: &frame, cr2: 0xffff_ffff_8000_0000, cr3: 0x1000 }.to_string()
    }

    #[test]
    fn a_page_fault_report_has_every_line() {
        let expected = "\
[panic] exception 14 (page fault), error code 0x3
[panic] page fault: write to a protected page
[panic] cr2 0xffffffff80000000 cr3 0x0000000000001000 rip 0xffffffff80001234
[panic] rsp 0xffffd00000020000 rflags 0x0000000000000046 cs 0x0000000000000008 ss 0x0000000000000010
[panic] rax 0x00000000000000a0 rbx 0x00000000000000b1 rcx 0x00000000000000c0 rdx 0x00000000000000d0
[panic] rsi 0x0000000000000051 rdi 0x00000000000000d1 rbp 0x00000000000000b0 r8 0x0000000000000008
[panic] r9 0x0000000000000009 r10 0x000000000000000a r11 0x000000000000000b r12 0x000000000000000c
[panic] r13 0x000000000000000d r14 0x000000000000000e r15 0x000000000000000f";
        assert_eq!(report(14, 3), expected);
    }

    #[test]
    fn other_exceptions_have_no_page_fault_line() {
        let report = report(8, 0);
        let mut lines = report.lines();
        assert_eq!(lines.next(), Some("[panic] exception 8 (double fault), error code 0x0"));
        assert!(lines.next().is_some_and(|line| line.starts_with("[panic] cr2 ")));
        assert_eq!(report.lines().count(), 7);
    }

    #[test]
    fn page_fault_error_codes_are_decoded() {
        let cases = [
            (0x0, "read from an unmapped page"),
            (0x1, "read from a protected page"),
            (0x2, "write to an unmapped page"),
            (0x3, "write to a protected page"),
            (0x10, "execute from an unmapped page"),
            (0x11, "execute from a protected page"),
            (0x9, "read from a page with a malformed table entry"),
        ];
        for (error_code, expected) in cases {
            assert_eq!(PageFaultCause(error_code).to_string(), expected);
        }
    }

    #[test]
    fn a_frame_knows_its_ring_and_if_it_can_be_returned_to() {
        assert!(!frame(14, 0).is_from_user());
        assert!(ExceptionFrame { cs: 0x33, ..frame(14, 0) }.is_from_user());
        for (rip, expected) in [
            (0, true),
            (0x7fff_ffff_ffff, true),
            (0x8000_0000_0000, false),
            (0xffff_7fff_ffff_ffff, false),
            (0xffff_8000_0000_0000, true),
            (u64::MAX, true),
        ] {
            assert_eq!(ExceptionFrame { rip, ..frame(0, 0) }.has_canonical_rip(), expected);
        }
    }

    #[test]
    fn names_and_error_codes_belong_to_their_vectors() {
        assert_eq!(name(NMI as u64), "non-maskable interrupt");
        assert_eq!(name(GENERAL_PROTECTION_FAULT as u64), "general protection fault");
        assert_eq!(name(MACHINE_CHECK as u64), "machine check");
        assert_eq!(name(30), "security exception");
        assert_eq!(name(32), RESERVED);
        assert_eq!(name(u64::MAX), RESERVED);
        let with_code: Vec<usize> = (0..VECTOR_COUNT).filter(|&v| has_error_code(v)).collect();
        assert_eq!(with_code, [8, 10, 11, 12, 13, 14, 17, 21, 29, 30]);
    }
}
