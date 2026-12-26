//! What the calls for files take and give.

use crate::limits::FILE_NAME_BYTES;
use core::ops::BitOr;

/// How [`Call::Open`](crate::Call::Open) opens a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenFlags(u64);

impl OpenFlags {
    /// Directories can be opened with this alone.
    pub const READ: Self = Self(1);
    pub const WRITE: Self = Self(2);
    /// Makes an empty file if there is none.
    pub const CREATE: Self = Self(4);
    /// Fails if there is something already. Needs [`Self::CREATE`].
    pub const EXCLUSIVE: Self = Self(8);
    /// Empties the file.
    pub const TRUNCATE: Self = Self(16);
    /// Every write goes to the end of the file.
    pub const APPEND: Self = Self(32);

    const ALL: Self = Self(63);

    /// `None` if a bit has no meaning, if neither reading nor writing is asked for, if something that
    /// changes the file comes without [`Self::WRITE`], or [`Self::EXCLUSIVE`] without
    /// [`Self::CREATE`].
    pub const fn from_bits(bits: u64) -> Option<Self> {
        let flags = Self(bits);
        let changes = flags.contains(Self::CREATE)
            || flags.contains(Self::TRUNCATE)
            || flags.contains(Self::APPEND);
        let is_valid = bits & !Self::ALL.0 == 0
            && (flags.contains(Self::READ) || flags.contains(Self::WRITE))
            && (flags.contains(Self::WRITE) || !changes)
            && (flags.contains(Self::CREATE) || !flags.contains(Self::EXCLUSIVE));
        if is_valid { Some(flags) } else { None }
    }

    pub const fn bits(self) -> u64 {
        self.0
    }

    /// Whether all of `flags` are set.
    pub const fn contains(self, flags: Self) -> bool {
        self.0 & flags.0 == flags.0
    }
}

impl BitOr for OpenFlags {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// What the offset of [`Call::Seek`](crate::Call::Seek) counts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub enum Origin {
    Start = 0,
    Current = 1,
    End = 2,
}

impl Origin {
    pub const fn from_number(number: u64) -> Option<Self> {
        match number {
            0 => Some(Self::Start),
            1 => Some(Self::Current),
            2 => Some(Self::End),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum FileKind {
    File = 1,
    Directory = 2,
    /// Only [`Call::StatusOfOpen`](crate::Call::StatusOfOpen) gives this and those after it. All else
    /// about them is zero, except for the size of shared memory.
    Terminal = 3,
    Pipe = 4,
    Socket = 5,
    Channel = 6,
    SharedMemory = 7,
    Display = 8,
    /// The side of a terminal that a window has.
    TerminalWindow = 9,
}

impl FileKind {
    pub const fn from_number(number: u32) -> Option<Self> {
        match number {
            1 => Some(Self::File),
            2 => Some(Self::Directory),
            3 => Some(Self::Terminal),
            4 => Some(Self::Pipe),
            5 => Some(Self::Socket),
            6 => Some(Self::Channel),
            7 => Some(Self::SharedMemory),
            8 => Some(Self::Display),
            9 => Some(Self::TerminalWindow),
            _ => None,
        }
    }
}

/// What [`Call::Status`](crate::Call::Status) and [`Call::StatusOfOpen`](crate::Call::StatusOfOpen)
/// write.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct RawFileStatus {
    /// A [`FileKind`].
    pub kind: u64,
    /// In bytes. That of a directory says nothing about how many entries it has.
    pub size: u64,
    /// Names the file or directory as long as it exists. Can be used again after that.
    pub node: u64,
    /// The user it belongs to.
    pub owner: u32,
    /// Bits of [`Mode`](crate::Mode).
    pub mode: u32,
}

impl RawFileStatus {
    pub fn to_bytes(self) -> [u8; size_of::<Self>()] {
        let mut bytes = [0; size_of::<Self>()];
        let owner_and_mode = u64::from(self.mode) << u32::BITS | u64::from(self.owner);
        let words = [self.kind, self.size, self.node, owner_and_mode];
        for (target, field) in bytes.chunks_exact_mut(8).zip(words) {
            target.copy_from_slice(&field.to_le_bytes());
        }
        bytes
    }
}

/// What [`Call::ReadDirectory`](crate::Call::ReadDirectory) writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct RawDirectoryEntry {
    /// A [`FileKind`].
    pub kind: u32,
    pub name_length: u32,
    /// As in [`RawFileStatus`].
    pub node: u64,
    /// UTF-8, followed by zeros.
    pub name: [u8; FILE_NAME_BYTES],
}

impl RawDirectoryEntry {
    pub const EMPTY: Self = Self { kind: 0, name_length: 0, node: 0, name: [0; FILE_NAME_BYTES] };

    /// `None` if the name is too long.
    pub fn new(kind: FileKind, node: u64, name: &str) -> Option<Self> {
        let mut entry =
            Self { kind: kind as u32, name_length: name.len() as u32, node, ..Self::EMPTY };
        entry.name.get_mut(..name.len())?.copy_from_slice(name.as_bytes());
        Some(entry)
    }

    /// `None` if it isn't one that the kernel writes.
    pub fn name(&self) -> Option<&str> {
        let bytes = self.name.get(..usize::try_from(self.name_length).ok()?)?;
        str::from_utf8(bytes).ok()
    }

    pub fn to_bytes(&self) -> [u8; size_of::<Self>()] {
        const NAME_START: usize = 16;
        let mut bytes = [0; size_of::<Self>()];
        bytes[..4].copy_from_slice(&self.kind.to_le_bytes());
        bytes[4..8].copy_from_slice(&self.name_length.to_le_bytes());
        bytes[8..NAME_START].copy_from_slice(&self.node.to_le_bytes());
        bytes[NAME_START..].copy_from_slice(&self.name);
        bytes
    }
}

const _: () = {
    assert!(size_of::<RawFileStatus>() == 32);
    assert!(size_of::<RawDirectoryEntry>() == 16 + FILE_NAME_BYTES);
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_sensible_flags_are_accepted() {
        let accepted: Vec<u64> =
            (0..128).filter(|&bits| OpenFlags::from_bits(bits).is_some()).collect();
        let expected: Vec<u64> = (0..64)
            .filter(|bits| {
                let [read, write, create, exclusive, truncate, append] =
                    [1, 2, 4, 8, 16, 32].map(|flag| bits & flag != 0);
                let is_plain_read = read && !(create || exclusive || truncate || append);
                if write { create || !exclusive } else { is_plain_read }
            })
            .collect();
        assert_eq!(accepted, expected);
        for bit in 6..64 {
            assert_eq!(OpenFlags::from_bits(1 | 1 << bit), None);
        }
        let flags = OpenFlags::WRITE | OpenFlags::CREATE;
        assert_eq!(OpenFlags::from_bits(flags.bits()), Some(flags));
        assert!(flags.contains(OpenFlags::WRITE) && !flags.contains(OpenFlags::READ));
        assert!(!flags.contains(OpenFlags::WRITE | OpenFlags::READ));
    }

    #[test]
    fn numbers_name_origins_and_kinds() {
        for origin in [Origin::Start, Origin::Current, Origin::End] {
            assert_eq!(Origin::from_number(origin as u64), Some(origin));
        }
        for kind in [
            FileKind::File,
            FileKind::Directory,
            FileKind::Terminal,
            FileKind::Pipe,
            FileKind::Socket,
            FileKind::Channel,
            FileKind::SharedMemory,
            FileKind::Display,
            FileKind::TerminalWindow,
        ] {
            assert_eq!(FileKind::from_number(kind as u32), Some(kind));
        }
        assert_eq!(Origin::from_number(3), None);
        assert_eq!(Origin::from_number(1 << 32), None);
        assert_eq!(FileKind::from_number(0), None);
        assert_eq!(FileKind::from_number(10), None);
    }

    #[test]
    fn bytes_lie_where_the_fields_do() {
        let status = RawFileStatus { kind: 1, size: 0x0203, node: 0x0405, owner: 6, mode: 7 };
        let bytes = status.to_bytes();
        assert_eq!((bytes[0], bytes[8], bytes[9], bytes[16], bytes[17]), (1, 3, 2, 5, 4));
        assert_eq!((bytes[24], bytes[28]), (6, 7));
        assert_eq!(bytes.iter().filter(|&&byte| byte != 0).count(), 7);

        let entry = RawDirectoryEntry::new(FileKind::Directory, 0x0708, "ab").unwrap();
        let bytes = entry.to_bytes();
        assert_eq!(bytes[..18], [2, 0, 0, 0, 2, 0, 0, 0, 8, 7, 0, 0, 0, 0, 0, 0, b'a', b'b']);
        assert!(bytes[18..].iter().all(|&byte| byte == 0));
        assert_eq!(core::mem::offset_of!(RawDirectoryEntry, name), 16);
        assert_eq!(core::mem::offset_of!(RawDirectoryEntry, node), 8);
    }

    #[test]
    fn a_name_fits_or_is_refused() {
        let longest = "n".repeat(FILE_NAME_BYTES);
        let entry = RawDirectoryEntry::new(FileKind::File, 1, &longest).unwrap();
        assert_eq!(entry.name(), Some(longest.as_str()));
        assert_eq!(RawDirectoryEntry::new(FileKind::File, 1, &format!("{longest}n")), None);
        for (name_length, first_byte) in [(113, b'a'), (u32::MAX, b'a'), (1, 0xff)] {
            let mut broken = RawDirectoryEntry { name_length, ..RawDirectoryEntry::EMPTY };
            broken.name[0] = first_byte;
            assert_eq!(broken.name(), None);
        }
    }
}
