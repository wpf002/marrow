//! Why memory setup or a request for memory failed.

use super::memory_map::MemoryMapError;
use core::fmt;
use paging::PagingError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryError {
    AlreadyInitialized,
    NotInitialized,
    /// The CPU lacks the named protection, or it didn't stay on.
    Protection(&'static str),
    MemoryMap(MemoryMapError),
    NoRoomForBitmap,
    Paging(PagingError),
    /// The loader didn't map this address.
    NotMappedByLoader(u64),
    /// The loader's physical memory behind a range that must be contiguous has a gap here.
    NotContiguous(u64),
    /// The kernel's own tables would lose or move this address, which is in use.
    WouldMove(u64),
    OutOfFrames,
    StackSize(u64),
    OutOfStackSlots,
    /// A device's registers can't start here: the range is empty, too long, or has RAM in it.
    DeviceRange(u64),
    OutOfDeviceSpace,
}

impl fmt::Display for MemoryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyInitialized => write!(formatter, "memory is already set up"),
            Self::NotInitialized => write!(formatter, "memory isn't set up yet"),
            Self::Protection(name) => write!(formatter, "the CPU can't turn on {name}"),
            Self::MemoryMap(error) => write!(formatter, "{error}"),
            Self::NoRoomForBitmap => {
                write!(formatter, "no usable memory region can hold the frame bitmap")
            }
            Self::Paging(error) => write!(formatter, "{error}"),
            Self::NotMappedByLoader(address) => {
                write!(formatter, "the loader left {address:#x} unmapped")
            }
            Self::NotContiguous(address) => {
                write!(formatter, "physical memory is not contiguous at {address:#x}")
            }
            Self::WouldMove(address) => {
                write!(formatter, "the memory map has no RAM behind {address:#x}")
            }
            Self::OutOfFrames => write!(formatter, "not enough free memory"),
            Self::StackSize(page_count) => {
                write!(formatter, "a kernel stack can't have {page_count} pages")
            }
            Self::OutOfStackSlots => write!(formatter, "every kernel stack slot is in use"),
            Self::DeviceRange(start) => {
                write!(formatter, "{start:#x} is not the start of a range of device memory")
            }
            Self::OutOfDeviceSpace => write!(formatter, "no address space is left for devices"),
        }
    }
}

impl From<MemoryMapError> for MemoryError {
    fn from(error: MemoryMapError) -> Self {
        Self::MemoryMap(error)
    }
}

impl From<PagingError> for MemoryError {
    fn from(error: PagingError) -> Self {
        Self::Paging(error)
    }
}
