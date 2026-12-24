use core::fmt;

/// `E` is the block device's own error type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error<E> {
    Device(E),
    Layout(LayoutError),
    Format(FormatError),
}

/// Why a partition table was refused. Partition numbers are indexes into the caller's slice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutError {
    DeviceTooSmall { blocks: u64, minimum: u64 },
    TooManyPartitions { count: usize },
    UnusedTypeGuid { partition: usize },
    PartitionOutOfRange { partition: usize },
    PartitionsOverlap { first: usize, second: usize },
    DuplicateGuid { first: usize, second: usize },
    NameTooLong { partition: usize },
}

/// Why a FAT32 volume was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormatError {
    VolumeOutsideDevice,
    VolumeTooLarge {
        blocks: u64,
    },
    /// FAT drivers pick the FAT width from the cluster count, so a smaller volume would be read
    /// as FAT16.
    TooFewClusters {
        clusters: u32,
        minimum: u32,
    },
    /// The first block does not fit the boot sector's 32-bit hidden sector count.
    FirstBlockTooLarge {
        first_block: u64,
    },
    ContentsTooLarge {
        needed: u64,
        available: u32,
    },
    FileTooLarge {
        bytes: u64,
    },
    DirectoryTooLarge {
        entries: usize,
    },
    DirectoriesTooDeep {
        maximum: usize,
    },
    DuplicateName,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameError {
    Empty,
    TooLong,
    InvalidCharacter(char),
}

impl<E> From<LayoutError> for Error<E> {
    fn from(error: LayoutError) -> Self {
        Self::Layout(error)
    }
}

impl<E> From<FormatError> for Error<E> {
    fn from(error: FormatError) -> Self {
        Self::Format(error)
    }
}

impl<E: fmt::Display> fmt::Display for Error<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Device(error) => write!(formatter, "device write failed: {error}"),
            Self::Layout(error) => write!(formatter, "invalid partition table: {error}"),
            Self::Format(error) => write!(formatter, "invalid FAT32 volume: {error}"),
        }
    }
}

impl fmt::Display for LayoutError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DeviceTooSmall { blocks, minimum } => {
                write!(formatter, "device has {blocks} blocks, needs {minimum}")
            }
            Self::TooManyPartitions { count } => write!(formatter, "{count} partitions"),
            Self::UnusedTypeGuid { partition } => {
                write!(formatter, "partition {partition} has the all-zero type GUID")
            }
            Self::PartitionOutOfRange { partition } => {
                write!(formatter, "partition {partition} is outside the usable blocks")
            }
            Self::PartitionsOverlap { first, second } => {
                write!(formatter, "partitions {first} and {second} overlap")
            }
            Self::DuplicateGuid { first, second } => {
                write!(formatter, "partitions {first} and {second} share a GUID")
            }
            Self::NameTooLong { partition } => {
                write!(formatter, "the name of partition {partition} is too long")
            }
        }
    }
}

impl fmt::Display for FormatError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::VolumeOutsideDevice => formatter.write_str("volume extends past the device"),
            Self::VolumeTooLarge { blocks } => write!(formatter, "{blocks} blocks is too large"),
            Self::TooFewClusters { clusters, minimum } => {
                write!(formatter, "{clusters} clusters, FAT32 needs {minimum}")
            }
            Self::FirstBlockTooLarge { first_block } => {
                write!(formatter, "first block {first_block} does not fit 32 bits")
            }
            Self::ContentsTooLarge { needed, available } => {
                write!(formatter, "contents need {needed} clusters, {available} exist")
            }
            Self::FileTooLarge { bytes } => write!(formatter, "file of {bytes} bytes"),
            Self::DirectoryTooLarge { entries } => {
                write!(formatter, "directory with {entries} entries")
            }
            Self::DirectoriesTooDeep { maximum } => {
                write!(formatter, "directories nested more than {maximum} deep")
            }
            Self::DuplicateName => formatter.write_str("two entries in a directory share a name"),
        }
    }
}

impl fmt::Display for NameError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("name is empty"),
            Self::TooLong => formatter.write_str("name does not fit its field"),
            Self::InvalidCharacter(character) => {
                write!(formatter, "character {character:?} is not allowed in the name")
            }
        }
    }
}

impl<E: core::error::Error> core::error::Error for Error<E> {}
impl core::error::Error for LayoutError {}
impl core::error::Error for FormatError {}
impl core::error::Error for NameError {}
