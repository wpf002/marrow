use core::fmt;

/// `E` is the block device's own error type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error<E> {
    Device(E),
    /// What the volume holds breaks a rule of the format.
    Corrupted(&'static str),
    NotFormatted,
    UnsupportedVersion(u32),
    /// The device is too small or too large for a volume.
    VolumeSize,
    OutOfMemory,
    ReadOnly,
    NotFound,
    AlreadyExists,
    NotDirectory,
    IsDirectory,
    /// A mode has bits without a meaning.
    InvalidMode,
    DirectoryNotEmpty,
    DirectoryFull,
    MoveIntoItself,
    NoSpace,
    FileTooLarge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameError {
    /// Empty, `.`, `..`, or with a slash or a control character.
    Invalid,
    TooLong,
}

/// What is wrong with bytes from the disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Damage(pub(crate) &'static str);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OutOfMemory;

impl<E> From<Damage> for Error<E> {
    fn from(damage: Damage) -> Self {
        Self::Corrupted(damage.0)
    }
}

impl<E> From<OutOfMemory> for Error<E> {
    fn from(_: OutOfMemory) -> Self {
        Self::OutOfMemory
    }
}

impl<E: fmt::Display> fmt::Display for Error<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::Device(error) => return write!(formatter, "the disk failed: {error}"),
            Self::Corrupted(what) => return write!(formatter, "the volume is damaged: {what}"),
            Self::UnsupportedVersion(version) => {
                return write!(formatter, "version {version} of the format isn't supported");
            }
            Self::NotFormatted => "there is no MarrowFS volume",
            Self::VolumeSize => "a volume has 4 MiB to 1 TiB",
            Self::OutOfMemory => "out of memory",
            Self::ReadOnly => "the volume is read-only",
            Self::NotFound => "not found",
            Self::AlreadyExists => "the name exists already",
            Self::NotDirectory => "not a directory",
            Self::IsDirectory => "is a directory",
            Self::InvalidMode => "the mode has unknown bits",
            Self::DirectoryNotEmpty => "the directory isn't empty",
            Self::DirectoryFull => "the directory is full",
            Self::MoveIntoItself => "a directory can't be moved into itself",
            Self::NoSpace => "no space left on the volume",
            Self::FileTooLarge => "the file would be too large",
        };
        formatter.write_str(text)
    }
}

impl fmt::Display for NameError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Invalid => "the name isn't allowed",
            Self::TooLong => "the name is too long",
        })
    }
}

impl<E: fmt::Debug + fmt::Display> core::error::Error for Error<E> {}
impl core::error::Error for NameError {}
