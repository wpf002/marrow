//! Everything that can stop the loader while the firmware is still in charge.

use boot::elf::ElfError;
use boot::paging::PagingError;
use core::fmt;
use uefi::Status;

#[derive(Debug)]
pub enum LoaderError {
    Firmware { action: &'static str, status: Status },
    KernelIsDirectory,
    KernelTruncated { expected: usize, read: usize },
    Kernel(ElfError),
    Paging(PagingError),
    MemorySize(u64),
    NoLinearFramebuffer,
    InconsistentFramebuffer { address: u64, byte_length: u64 },
    NoExecuteUnsupported,
    FiveLevelPagingActive,
}

impl LoaderError {
    /// For `map_err`: attaches what the loader was doing to a firmware error.
    pub fn firmware<Payload: fmt::Debug>(
        action: &'static str,
    ) -> impl Fn(uefi::Error<Payload>) -> Self {
        move |error| Self::Firmware { action, status: error.status() }
    }
}

impl fmt::Display for LoaderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Firmware { action, status } => write!(formatter, "can't {action}: {status}"),
            Self::KernelIsDirectory => write!(formatter, "kernel path is a directory"),
            Self::KernelTruncated { expected, read } => {
                write!(formatter, "kernel file ended after {read} of {expected} bytes")
            }
            Self::Kernel(error) => write!(formatter, "invalid kernel file: {error}"),
            Self::Paging(error) => write!(formatter, "can't build page tables: {error}"),
            Self::MemorySize(end) => {
                write!(formatter, "memory ending at {end:#x} doesn't fit the direct map")
            }
            Self::NoLinearFramebuffer => {
                write!(formatter, "no display offers a linear 32-bit RGB or BGR framebuffer")
            }
            Self::InconsistentFramebuffer { address, byte_length } => write!(
                formatter,
                "framebuffer at {address:#x} is too small for its mode: {byte_length:#x} bytes"
            ),
            Self::NoExecuteUnsupported => write!(formatter, "CPU has no no-execute page support"),
            Self::FiveLevelPagingActive => {
                write!(formatter, "firmware enabled 5-level paging, which is not supported")
            }
        }
    }
}

impl From<ElfError> for LoaderError {
    fn from(error: ElfError) -> Self {
        Self::Kernel(error)
    }
}

impl From<PagingError> for LoaderError {
    fn from(error: PagingError) -> Self {
        Self::Paging(error)
    }
}
