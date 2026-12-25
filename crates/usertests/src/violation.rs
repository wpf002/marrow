//! What `violator` does wrong, and how the CPU answers.

/// What it takes to end a process, besides the address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault {
    pub vector: u8,
    pub error_code: u64,
}

const DIVIDE_ERROR: u8 = 0;
const DEBUG: u8 = 1;
const INVALID_OPCODE: u8 = 6;
const STACK_FAULT: u8 = 12;
const GENERAL_PROTECTION: u8 = 13;
pub const PAGE_FAULT: u8 = 14;
const X87_ERROR: u8 = 16;
const SIMD_ERROR: u8 = 19;

const PRESENT: u64 = 1;
const WRITE: u64 = 1 << 1;
const USER: u64 = 1 << 2;
const FETCH: u64 = 1 << 4;

const LOWER_HALF_END: u64 = 1 << 47;
const UPPER_HALF_START: u64 = LOWER_HALF_END.wrapping_neg();

impl Fault {
    const fn plain(vector: u8) -> Self {
        Self { vector, error_code: 0 }
    }

    /// As the kernel names it.
    pub const fn name(self) -> &'static str {
        match self.vector {
            DIVIDE_ERROR => "divide error",
            DEBUG => "debug",
            INVALID_OPCODE => "invalid opcode",
            STACK_FAULT => "stack segment fault",
            GENERAL_PROTECTION => "general protection fault",
            PAGE_FAULT => "page fault",
            X87_ERROR => "x87 floating point error",
            SIMD_ERROR => "SIMD floating point error",
            _ => "unexpected",
        }
    }

    pub const fn has_address(self) -> bool {
        self.vector == PAGE_FAULT
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub enum Access {
    Read = 1,
    Write = 2,
    Execute = 3,
}

impl Access {
    pub const ALL: [Self; 3] = [Self::Read, Self::Write, Self::Execute];

    const fn error_code(self) -> u64 {
        match self {
            Self::Read => USER,
            Self::Write => USER | WRITE,
            Self::Execute => USER | FETCH,
        }
    }
}

macro_rules! kinds {
    ($($kind:ident)*) => {
        /// Violations that need no address from outside.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Kind { $($kind),* }

        impl Kind {
            pub const ALL: &[Self] = &[$(Self::$kind),*];
        }
    };
}

kinds! {
    WriteOwnCode WriteOwnConstant ExecuteOwnStack ExecuteOwnData ExecuteMappedPage UseAfterUnmap
    OverflowStack ReadAboveStack PushOutsideAddressSpace
    ReadThroughFs ReadThroughGs
    Halt MaskInterrupts UnmaskInterrupts ReadPort WritePort
    ReadControlRegister SwitchPageTables DisableProtections WriteDebugRegister
    ReadModelRegister WriteModelRegister ReadPerformanceCounter
    LoadGlobalTable LoadInterruptTable LoadTaskRegister LoadKernelSelector CallKernelSegment
    InvalidatePage SwapGs ReturnFromSystemCall
    RaiseInterrupt80 RaiseTimerInterrupt RaiseReschedule RaisePageFault RaiseDoubleFault RaiseNmi
    Breakpoint DebugTrap SingleStep UndefinedInstruction DivideByZero
    SysEnter UseAvx ReadExtendedControl ReadFsBase
    RaiseX87Error RaiseSimdError
    StoreGlobalTable StoreMachineStatus
}

impl Kind {
    /// Without UMIP the CPU lets programs do this.
    pub const fn needs_umip(self) -> bool {
        matches!(self, Self::StoreGlobalTable | Self::StoreMachineStatus)
    }

    /// `is_amd` tells which vendor's rules the CPU follows.
    pub fn fault(self, is_amd: bool) -> Fault {
        const KERNEL_CODE_SELECTOR: u64 = 0x08;
        const KERNEL_DATA_SELECTOR: u64 = 0x10;
        let page_fault = |error_code| Fault { vector: PAGE_FAULT, error_code };
        let protection = |error_code| Fault { vector: GENERAL_PROTECTION, error_code };
        // A gate that user code may not use is reported by its place in the interrupt table.
        let gate = |vector: u64| protection(vector << 3 | 2);
        match self {
            Self::WriteOwnCode | Self::WriteOwnConstant => page_fault(USER | WRITE | PRESENT),
            Self::ExecuteOwnStack | Self::ExecuteOwnData | Self::ExecuteMappedPage => {
                page_fault(USER | FETCH | PRESENT)
            }
            Self::UseAfterUnmap
            | Self::ReadAboveStack
            | Self::ReadThroughFs
            | Self::ReadThroughGs => page_fault(USER),
            Self::OverflowStack => page_fault(USER | WRITE),
            Self::PushOutsideAddressSpace => Fault::plain(STACK_FAULT),
            Self::LoadKernelSelector => protection(KERNEL_DATA_SELECTOR),
            Self::CallKernelSegment => protection(KERNEL_CODE_SELECTOR),
            Self::RaiseInterrupt80 => gate(0x80),
            Self::RaiseTimerInterrupt => gate(0xe0),
            Self::RaiseReschedule => gate(0xe1),
            Self::RaisePageFault => gate(14),
            Self::RaiseDoubleFault => gate(8),
            Self::RaiseNmi => gate(2),
            Self::Breakpoint => gate(3),
            Self::DebugTrap | Self::SingleStep => Fault::plain(DEBUG),
            Self::SysEnter if is_amd => Fault::plain(INVALID_OPCODE),
            Self::UndefinedInstruction
            | Self::UseAvx
            | Self::ReadExtendedControl
            | Self::ReadFsBase => Fault::plain(INVALID_OPCODE),
            Self::DivideByZero => Fault::plain(DIVIDE_ERROR),
            Self::RaiseX87Error => Fault::plain(X87_ERROR),
            Self::RaiseSimdError => Fault::plain(SIMD_ERROR),
            _ => protection(0),
        }
    }
}

/// One thing that `violator` does. It fits in the argument of a program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Violation {
    /// The address is a multiple of 16. In the lower half it isn't mapped, in the upper half it is.
    Memory(Access, u64),
    Kind(Kind),
}

impl Violation {
    const ACCESS_BITS: u64 = 0xf;

    pub const fn to_argument(self) -> u64 {
        match self {
            Self::Memory(access, address) => {
                assert!(address & Self::ACCESS_BITS == 0);
                address | access as u64
            }
            Self::Kind(kind) => (kind as u64 + 1) << Self::ACCESS_BITS.count_ones(),
        }
    }

    pub fn from_argument(argument: u64) -> Option<Self> {
        let low_bits = argument & Self::ACCESS_BITS;
        if low_bits == 0 {
            let index = (argument >> Self::ACCESS_BITS.count_ones()).checked_sub(1)?;
            return Kind::ALL.get(usize::try_from(index).ok()?).copied().map(Self::Kind);
        }
        let access = Access::ALL.into_iter().find(|access| *access as u64 == low_bits)?;
        Some(Self::Memory(access, argument & !Self::ACCESS_BITS))
    }

    pub fn fault(self, is_amd: bool) -> Fault {
        match self {
            Self::Memory(access, address) => match address {
                0..LOWER_HALF_END => Fault { vector: PAGE_FAULT, error_code: access.error_code() },
                UPPER_HALF_START.. => {
                    Fault { vector: PAGE_FAULT, error_code: access.error_code() | PRESENT }
                }
                _ => Fault::plain(GENERAL_PROTECTION),
            },
            Self::Kind(kind) => kind.fault(is_amd),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn violations_survive_the_argument() {
        let kinds = Kind::ALL.iter().map(|&kind| Violation::Kind(kind));
        let addresses = [0, 0x10, 0x40_0000, 1 << 47, 0xffff_8000_0000_0000, 0u64.wrapping_sub(16)];
        let accesses = addresses.into_iter().flat_map(|address| {
            Access::ALL.into_iter().map(move |access| Violation::Memory(access, address))
        });
        for violation in kinds.chain(accesses) {
            assert_eq!(Violation::from_argument(violation.to_argument()), Some(violation));
        }
        for argument in [crate::guard::ALL_KINDS, crate::guard::ALL_KINDS_WITH_UMIP, 0xffff_0000] {
            assert_eq!(Violation::from_argument(argument), None);
        }
    }

    #[test]
    fn the_address_decides_the_fault() {
        let fault = |access, address| {
            let Fault { vector, error_code } = Violation::Memory(access, address).fault(false);
            (vector, error_code)
        };
        assert_eq!(fault(Access::Read, 0), (14, 4));
        assert_eq!(fault(Access::Write, 0x7fff_ffff_f000), (14, 6));
        assert_eq!(fault(Access::Execute, 0xffff_8000_0000_0000), (14, 0x15));
        assert_eq!(fault(Access::Write, 0xffff_ffff_8000_0000), (14, 7));
        assert_eq!(fault(Access::Read, 0x8000_0000_0000), (13, 0));
        assert_eq!(fault(Access::Read, 0xffff_7fff_ffff_fff0), (13, 0));
    }
}
