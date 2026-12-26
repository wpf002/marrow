//! What the calls for processes take and give.

use crate::limits::FILE_NAME_BYTES;

/// How a process ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitStatus {
    /// It called [`Call::Exit`](crate::Call::Exit) with this code.
    Exited(i32),
    /// The kernel ended it because of this CPU exception.
    Killed { vector: u8 },
    /// Another process ended it with [`Call::Terminate`](crate::Call::Terminate).
    Terminated,
    /// The user ended it at the terminal.
    Interrupted,
}

/// An [`ExitStatus`] as [`Call::Wait`](crate::Call::Wait) writes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct RawExitStatus {
    pub reason: u32,
    /// The exit code, the exception vector, or zero.
    pub value: u32,
}

impl RawExitStatus {
    const EXITED: u32 = 0;
    const KILLED: u32 = 1;
    const TERMINATED: u32 = 2;
    const INTERRUPTED: u32 = 3;

    pub fn to_bytes(self) -> [u8; size_of::<Self>()] {
        (u64::from(self.value) << u32::BITS | u64::from(self.reason)).to_le_bytes()
    }
}

impl From<ExitStatus> for RawExitStatus {
    fn from(status: ExitStatus) -> Self {
        match status {
            ExitStatus::Exited(code) => Self { reason: Self::EXITED, value: code as u32 },
            ExitStatus::Killed { vector } => Self { reason: Self::KILLED, value: vector.into() },
            ExitStatus::Terminated => Self { reason: Self::TERMINATED, value: 0 },
            ExitStatus::Interrupted => Self { reason: Self::INTERRUPTED, value: 0 },
        }
    }
}

/// The value isn't one that the kernel writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidExitStatus;

impl TryFrom<RawExitStatus> for ExitStatus {
    type Error = InvalidExitStatus;

    fn try_from(raw: RawExitStatus) -> Result<Self, InvalidExitStatus> {
        match (raw.reason, raw.value) {
            (RawExitStatus::EXITED, code) => Ok(Self::Exited(code as i32)),
            (RawExitStatus::TERMINATED, 0) => Ok(Self::Terminated),
            (RawExitStatus::INTERRUPTED, 0) => Ok(Self::Interrupted),
            (RawExitStatus::KILLED, vector) => u8::try_from(vector)
                .map(|vector| Self::Killed { vector })
                .map_err(|_| InvalidExitStatus),
            _ => Err(InvalidExitStatus),
        }
    }
}

/// What [`Call::Start`](crate::Call::Start) reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct RawStartRequest {
    /// Address and length of the path of the executable.
    pub path: u64,
    pub path_length: u64,
    /// Address and length of the argument block, which the kernel copies without looking at it. It has
    /// 1 to [`ARGUMENT_BYTES`](crate::limits::ARGUMENT_BYTES) bytes. By convention it holds the
    /// absolute path of the current directory, then the name the program was called by, then its
    /// arguments, all in UTF-8 and each followed by a zero byte.
    pub arguments: u64,
    pub arguments_length: u64,
    /// The caller's descriptors that the child gets as 0, 1 and 2, or [`Self::NO_DESCRIPTOR`]. The
    /// same one can be given more than once. The child shares the position in a file with the caller. It
    /// gets no other descriptors.
    pub descriptors: [u32; 3],
    /// Bits of [`StartFlags`].
    pub flags: u32,
    /// [`Self::SAME_GROUP`], [`Self::NEW_GROUP`], or the group of a child that the caller hasn't waited
    /// for.
    pub group: u64,
    /// [`Self::SAME_SESSION`], [`Self::NEW_SESSION`], or the id of a session whose first process still
    /// runs. Only the system can ask for the last two.
    pub session: u64,
    /// The user that the program runs as. Only the system can give one that isn't
    /// [`SAME_USER`](crate::SAME_USER). A program with
    /// [`Mode::RUNS_AS_OWNER`](crate::Mode::RUNS_AS_OWNER) runs as the owner of its file, started by
    /// this one.
    pub user: u32,
    /// Must be zero.
    pub reserved: u32,
}

impl RawStartRequest {
    pub const NO_DESCRIPTOR: u32 = u32::MAX;
    /// The child joins the group of the caller.
    pub const SAME_GROUP: u64 = 0;
    /// The child starts a group, which has the process id of the child as its id.
    pub const NEW_GROUP: u64 = u64::MAX;
    /// The child joins the session of the caller. One of `init` starts a session.
    pub const SAME_SESSION: u64 = 0;
    /// The child starts a session, which has the process id of the child as its id and ends with it.
    pub const NEW_SESSION: u64 = u64::MAX;

    pub fn from_bytes(bytes: [u8; size_of::<Self>()]) -> Self {
        let mut words = [0; size_of::<Self>() / 8];
        for (word, source) in words.iter_mut().zip(bytes.as_chunks().0) {
            *word = u64::from_le_bytes(*source);
        }
        let [path, path_length, arguments, arguments_length, first, second, group, session, last] =
            words;
        Self {
            path,
            path_length,
            arguments,
            arguments_length,
            descriptors: [first as u32, (first >> 32) as u32, second as u32],
            flags: (second >> 32) as u32,
            group,
            session,
            user: last as u32,
            reserved: (last >> 32) as u32,
        }
    }
}

/// How [`Call::Start`](crate::Call::Start) starts a program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartFlags(u32);

impl StartFlags {
    pub const NONE: Self = Self(0);
    /// The terminal gets the child's group as the one that Ctrl+C ends and that can read. It goes
    /// back to the group of the caller once nobody outside the child's group waits for a running
    /// process of it.
    ///
    /// The caller or the child must have the terminal as a descriptor, or this gives
    /// [`Error::NotTerminal`](crate::Error::NotTerminal). A child without one can still be ended by
    /// Ctrl+C.
    ///
    /// Only `init`, a process in the terminal's current group, and the one that this group would
    /// go back to can ask for this. Others get [`Error::NotPermitted`](crate::Error::NotPermitted).
    pub const FOREGROUND: Self = Self(1);
    /// The terminal at the child's descriptor 0 becomes the terminal of the child and of what it
    /// starts, with the child's group in front. Ctrl+C there never ends the child itself. Needs
    /// [`RawStartRequest::NEW_GROUP`]. Except for the system, the terminal must be one of a window that
    /// has no group in front yet.
    pub const OWN_TERMINAL: Self = Self(2);

    const ALL: u32 = Self::FOREGROUND.0 | Self::OWN_TERMINAL.0;

    /// `None` if a bit has no meaning.
    pub const fn from_bits(bits: u32) -> Option<Self> {
        if bits & !Self::ALL == 0 { Some(Self(bits)) } else { None }
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn with(self, flags: Self) -> Self {
        Self(self.0 | flags.0)
    }

    /// Whether all of `flags` are set.
    pub const fn contains(self, flags: Self) -> bool {
        self.0 & flags.0 == flags.0
    }
}

/// What [`Call::Pipe`](crate::Call::Pipe) writes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct RawPipe {
    /// The descriptor to read from.
    pub reader: u32,
    /// The descriptor to write to.
    pub writer: u32,
}

impl RawPipe {
    pub fn to_bytes(self) -> [u8; size_of::<Self>()] {
        (u64::from(self.writer) << u32::BITS | u64::from(self.reader)).to_le_bytes()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum ProcessState {
    Running = 1,
    /// Its parent hasn't waited for it yet.
    Ended = 2,
}

impl ProcessState {
    pub const fn from_number(number: u32) -> Option<Self> {
        match number {
            1 => Some(Self::Running),
            2 => Some(Self::Ended),
            _ => None,
        }
    }
}

/// What [`Call::NextProcess`](crate::Call::NextProcess) writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct RawProcessEntry {
    pub id: u64,
    /// Zero if it has none.
    pub parent: u64,
    pub group: u64,
    /// The id of the first process of its session.
    pub session: u64,
    /// Pages of memory that the program itself can use.
    pub pages: u64,
    /// The user it runs as.
    pub user: u32,
    /// Zero.
    pub reserved: u32,
    /// A [`ProcessState`].
    pub state: u32,
    pub name_length: u32,
    /// The last part of the path of its executable. UTF-8, followed by zeros.
    pub name: [u8; FILE_NAME_BYTES],
}

impl RawProcessEntry {
    pub const EMPTY: Self = Self {
        id: 0,
        parent: 0,
        group: 0,
        session: 0,
        pages: 0,
        user: 0,
        reserved: 0,
        state: 0,
        name_length: 0,
        name: [0; FILE_NAME_BYTES],
    };

    /// `None` if the kernel doesn't write such a name.
    pub fn name(&self) -> Option<&str> {
        str::from_utf8(self.name.get(..self.name_length as usize)?).ok()
    }

    pub fn to_bytes(&self) -> [u8; size_of::<Self>()] {
        const NAME_START: usize = size_of::<RawProcessEntry>() - FILE_NAME_BYTES;
        let mut bytes = [0; size_of::<Self>()];
        let state_and_length = u64::from(self.name_length) << u32::BITS | u64::from(self.state);
        let user = u64::from(self.reserved) << u32::BITS | u64::from(self.user);
        let words =
            [self.id, self.parent, self.group, self.session, self.pages, user, state_and_length];
        for (target, word) in bytes.chunks_exact_mut(8).zip(words) {
            target.copy_from_slice(&word.to_le_bytes());
        }
        bytes[NAME_START..].copy_from_slice(&self.name);
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::transmute;

    #[test]
    fn exit_statuses_survive_the_copy() {
        let statuses = [
            ExitStatus::Exited(0),
            ExitStatus::Exited(-1),
            ExitStatus::Exited(i32::MIN),
            ExitStatus::Killed { vector: 14 },
            ExitStatus::Terminated,
            ExitStatus::Interrupted,
        ];
        for status in statuses {
            assert_eq!(ExitStatus::try_from(RawExitStatus::from(status)), Ok(status));
        }
        let raw = RawExitStatus { reason: 1, value: 14 };
        assert_eq!(raw.to_bytes(), [1, 0, 0, 0, 14, 0, 0, 0]);
        for (reason, value) in [(1, 256), (2, 1), (3, 1), (4, 0), (u32::MAX, 0)] {
            assert_eq!(
                ExitStatus::try_from(RawExitStatus { reason, value }),
                Err(InvalidExitStatus)
            );
        }
    }

    #[test]
    fn structures_have_the_layout_that_programs_see() {
        let request = RawStartRequest {
            path: 1,
            path_length: 2,
            arguments: 3,
            arguments_length: 4,
            descriptors: [5, 6, 7],
            flags: 8,
            group: 9,
            session: 10,
            user: 11,
            reserved: 12,
        };
        // SAFETY: the structure has no padding, which its size shows.
        let bytes = unsafe { transmute::<RawStartRequest, [u8; 72]>(request) };
        assert_eq!(RawStartRequest::from_bytes(bytes), request);

        let pipe = RawPipe { reader: 3, writer: 4 };
        // SAFETY: as above.
        assert_eq!(pipe.to_bytes(), unsafe { transmute::<RawPipe, [u8; 8]>(pipe) });

        let mut entry = RawProcessEntry {
            id: 1,
            parent: 2,
            group: 3,
            session: 5,
            pages: 4,
            user: 6,
            state: ProcessState::Ended as u32,
            name_length: 2,
            ..RawProcessEntry::EMPTY
        };
        entry.name[..2].copy_from_slice(b"sh");
        assert_eq!(entry.name(), Some("sh"));
        // SAFETY: as above.
        assert_eq!(entry.to_bytes(), unsafe { transmute::<RawProcessEntry, [u8; 168]>(entry) });
        entry.name_length = FILE_NAME_BYTES as u32 + 1;
        assert_eq!(entry.name(), None);
    }

    #[test]
    fn unknown_flags_are_refused() {
        assert_eq!(StartFlags::from_bits(1), Some(StartFlags::FOREGROUND));
        assert_eq!(StartFlags::from_bits(0), Some(StartFlags::NONE));
        assert_eq!(StartFlags::from_bits(3).map(StartFlags::bits), Some(3));
        assert_eq!(StartFlags::from_bits(4), None);
    }
}
