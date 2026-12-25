//! The contract between the kernel and user programs: call numbers, error codes, limits and the
//! layout of the user address space.
//!
//! A program calls the kernel with `syscall`. The number is in `rax` and the arguments are in
//! `rdi`, `rsi`, `rdx`, `r10`, `r8` and `r9`. The result is in `rax`, where a negative value is an
//! [`Error`]. The CPU overwrites `rcx` and `r11`. The kernel preserves every other general
//! register, the flags and the FPU state. The segment registers `ds`, `es`, `fs` and `gs` can become
//! zero at any time.
//!
//! A program starts at its ELF entry point with the argument of [`Call::Spawn`] in `rdi`, the stack
//! pointer at [`layout::STACK_TOP`], and every other general register zero.
#![cfg_attr(not(test), no_std)]

/// Where the parts of a process lie. Everything else in the lower half stays unmapped.
pub mod layout {
    pub const PAGE_SIZE: u64 = 4096;

    /// User memory lies in `USER_START..USER_END`. Page 0 is never mapped. Neither is the last page
    /// of the lower half, so the address after any instruction is canonical.
    pub const USER_START: u64 = PAGE_SIZE;
    pub const USER_END: u64 = 0x0000_7fff_ffff_f000;

    /// The segments of a program must lie in `IMAGE_START..IMAGE_END`.
    pub const IMAGE_START: u64 = 0x0040_0000;
    pub const IMAGE_END: u64 = 0x4000_0000;

    /// [`Call::Map`](super::Call::Map) hands out pages in `MAP_START..MAP_END`.
    pub const MAP_START: u64 = 0x0000_0010_0000_0000;
    pub const MAP_END: u64 = MAP_START + 64 * 1024 * 1024;

    /// The page below `STACK_BOTTOM` is never mapped, so an overflow faults.
    pub const STACK_TOP: u64 = 0x0000_7fff_fff0_0000;
    pub const STACK_SIZE: u64 = 64 * 1024;
    pub const STACK_BOTTOM: u64 = STACK_TOP - STACK_SIZE;
}

/// What one process can use at most.
pub mod limits {
    /// Pages of all segments of a program together.
    pub const IMAGE_PAGES: u64 = 1024;
    /// Pages that a process has from [`Call::Map`](super::Call::Map) at one time.
    pub const MAPPED_PAGES: u64 = 1024;
    /// Children that run or that nobody has waited for.
    pub const CHILDREN: usize = 16;
    /// Bytes in one [`Call::Log`](super::Call::Log).
    pub const LOG_BYTES: usize = 200;
    /// Bytes in the name of a program.
    pub const NAME_BYTES: usize = 32;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub enum Call {
    /// `(code)`: ends the process. Only the low 32 bits of the code count. Never returns.
    Exit = 0,
    /// `(text, length)`: writes one line to the kernel log. Bytes that aren't printable ASCII are
    /// replaced.
    Log = 1,
    /// `()`: lets other threads run first.
    Yield = 2,
    /// `(nanoseconds)`: waits at least that long.
    Sleep = 3,
    /// `()`: returns the caller's process id, which is never zero and never used again.
    ProcessId = 4,
    /// `()`: returns the nanoseconds since the kernel started its clock.
    Clock = 5,
    /// `(byte_length)`: maps that many bytes of zeroed memory, rounded up to whole pages, that can
    /// be read and written but not executed. Returns the address.
    Map = 6,
    /// `(address, byte_length)`: takes back whole pages from [`Call::Map`]. The range may cover
    /// part of a mapping or several. Changes nothing if a page in it isn't mapped.
    Unmap = 7,
    /// `(name, name_length, argument)`: starts a program as a child and returns its process id.
    Spawn = 8,
    /// `(process_id, status)`: waits until that child has ended and writes its [`RawExitStatus`].
    /// Each child can be waited for once.
    Wait = 9,
}

impl Call {
    pub const ALL: [Self; 10] = [
        Self::Exit,
        Self::Log,
        Self::Yield,
        Self::Sleep,
        Self::ProcessId,
        Self::Clock,
        Self::Map,
        Self::Unmap,
        Self::Spawn,
        Self::Wait,
    ];

    pub fn from_number(number: u64) -> Option<Self> {
        Self::ALL.into_iter().find(|call| *call as u64 == number)
    }
}

/// Why a call failed. A failed call has changed nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i64)]
pub enum Error {
    UnknownCall = -1,
    /// A buffer isn't entirely in user memory that is mapped with the needed permission.
    BadAddress = -2,
    /// A length is zero or misaligned, or a range isn't one that the call accepts.
    InvalidArgument = -3,
    /// A buffer is longer than the call accepts.
    TooLong = -4,
    /// No program has this name.
    NoSuchProgram = -5,
    /// The process id isn't that of a child that can be waited for.
    NoSuchChild = -6,
    /// The process or the system has as many of these as it can have.
    LimitReached = -7,
    OutOfMemory = -8,
    /// The program's file isn't a valid executable.
    BadExecutable = -9,
}

impl Error {
    pub const ALL: [Self; 9] = [
        Self::UnknownCall,
        Self::BadAddress,
        Self::InvalidArgument,
        Self::TooLong,
        Self::NoSuchProgram,
        Self::NoSuchChild,
        Self::LimitReached,
        Self::OutOfMemory,
        Self::BadExecutable,
    ];
}

/// The value of `rax` after a call. A successful result must be below 2^63.
pub fn encode_result(result: Result<u64, Error>) -> u64 {
    match result {
        Ok(value) => {
            debug_assert!(value <= i64::MAX as u64, "{value:#x} would read as an error");
            value
        }
        Err(error) => error as i64 as u64,
    }
}

/// `None` if `value` is negative but no known error.
pub fn decode_result(value: u64) -> Option<Result<u64, Error>> {
    if value <= i64::MAX as u64 {
        return Some(Ok(value));
    }
    Error::ALL.into_iter().find(|error| *error as i64 as u64 == value).map(Err)
}

/// How a process ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitStatus {
    /// It called [`Call::Exit`] with this code.
    Exited(i32),
    /// The kernel ended it because of this CPU exception.
    Killed { vector: u8 },
}

/// An [`ExitStatus`] as [`Call::Wait`] writes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct RawExitStatus {
    pub reason: u32,
    /// The exit code or the exception vector.
    pub value: u32,
}

impl RawExitStatus {
    const EXITED: u32 = 0;
    const KILLED: u32 = 1;

    pub fn to_bytes(self) -> [u8; size_of::<Self>()] {
        (u64::from(self.value) << u32::BITS | u64::from(self.reason)).to_le_bytes()
    }
}

impl From<ExitStatus> for RawExitStatus {
    fn from(status: ExitStatus) -> Self {
        match status {
            ExitStatus::Exited(code) => Self { reason: Self::EXITED, value: code as u32 },
            ExitStatus::Killed { vector } => Self { reason: Self::KILLED, value: vector.into() },
        }
    }
}

/// The value isn't one that the kernel writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidExitStatus;

impl TryFrom<RawExitStatus> for ExitStatus {
    type Error = InvalidExitStatus;

    fn try_from(raw: RawExitStatus) -> Result<Self, InvalidExitStatus> {
        match raw.reason {
            RawExitStatus::EXITED => Ok(Self::Exited(raw.value as i32)),
            RawExitStatus::KILLED => u8::try_from(raw.value)
                .map(|vector| Self::Killed { vector })
                .map_err(|_| InvalidExitStatus),
            _ => Err(InvalidExitStatus),
        }
    }
}

const _: () = {
    use layout::*;
    assert!(USER_START <= IMAGE_START && IMAGE_END <= MAP_START);
    assert!(MAP_END < STACK_BOTTOM && STACK_TOP <= USER_END);
    assert!(limits::MAPPED_PAGES * PAGE_SIZE <= MAP_END - MAP_START);
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_name_their_calls() {
        for (number, call) in (0..).zip(Call::ALL) {
            assert_eq!(Call::from_number(number), Some(call));
        }
        assert_eq!(Call::from_number(10), None);
        assert_eq!(Call::from_number(1 << 32), None);
        assert_eq!(Call::from_number(u64::MAX), None);
    }

    #[test]
    fn results_survive_the_register() {
        for result in Error::ALL.map(Err).into_iter().chain([Ok(0), Ok(i64::MAX as u64)]) {
            assert_eq!(decode_result(encode_result(result)), Some(result));
        }
        assert_eq!(encode_result(Err(Error::BadAddress)), 0xffff_ffff_ffff_fffe);
        assert_eq!(decode_result(1 << 63), None);
        assert_eq!(decode_result(-10_i64 as u64), None);
    }

    #[test]
    fn exit_statuses_survive_the_copy() {
        let statuses = [
            ExitStatus::Exited(0),
            ExitStatus::Exited(-1),
            ExitStatus::Exited(i32::MIN),
            ExitStatus::Killed { vector: 14 },
        ];
        for status in statuses {
            assert_eq!(ExitStatus::try_from(RawExitStatus::from(status)), Ok(status));
        }
        let raw = RawExitStatus { reason: 1, value: 14 };
        assert_eq!(raw.to_bytes(), [1, 0, 0, 0, 14, 0, 0, 0]);
        for (reason, value) in [(1, 256), (2, 0), (u32::MAX, 0)] {
            assert_eq!(
                ExitStatus::try_from(RawExitStatus { reason, value }),
                Err(InvalidExitStatus)
            );
        }
    }
}
