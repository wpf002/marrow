//! What programs learn about errors of the filesystem.

use crate::drivers::block::BlockError;
use abi::Error;

pub type VolumeError = marrowfs::Error<BlockError>;

pub fn for_program(error: VolumeError) -> Error {
    match error {
        VolumeError::Device(BlockError::WritesLost) => Error::WritesLost,
        VolumeError::Device(_) => Error::DiskFailed,
        // The last three come from a mount only, which no program can ask for.
        VolumeError::Corrupted(_)
        | VolumeError::NotFormatted
        | VolumeError::UnsupportedVersion(_)
        | VolumeError::VolumeSize => Error::Corrupted,
        VolumeError::OutOfMemory => Error::OutOfMemory,
        VolumeError::ReadOnly => Error::ReadOnly,
        VolumeError::NotFound => Error::NotFound,
        VolumeError::AlreadyExists => Error::AlreadyExists,
        VolumeError::NotDirectory => Error::NotDirectory,
        VolumeError::IsDirectory => Error::IsDirectory,
        VolumeError::DirectoryNotEmpty => Error::DirectoryNotEmpty,
        VolumeError::DirectoryFull | VolumeError::NoSpace => Error::NoSpace,
        VolumeError::MoveIntoItself | VolumeError::InvalidMode => Error::InvalidArgument,
        VolumeError::FileTooLarge => Error::FileTooLarge,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lost_writes_are_told_from_other_failures_of_the_disk() {
        let from_disk = |error| for_program(VolumeError::Device(error));
        assert_eq!(from_disk(BlockError::WritesLost), Error::WritesLost);
        for error in [
            BlockError::PartialSector,
            BlockError::OutOfRange,
            BlockError::Device(0x281),
            BlockError::TimedOut,
            BlockError::Unavailable,
        ] {
            assert_eq!(from_disk(error), Error::DiskFailed);
        }
    }
}
