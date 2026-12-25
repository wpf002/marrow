//! What every disk driver offers.

use alloc::string::String;
use core::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SectorSize {
    Bytes512,
    Bytes4096,
}

impl SectorSize {
    pub const fn bytes(self) -> usize {
        match self {
            Self::Bytes512 => 512,
            Self::Bytes4096 => 4096,
        }
    }

    pub const fn from_bytes(bytes: u64) -> Option<Self> {
        match bytes {
            512 => Some(Self::Bytes512),
            4096 => Some(Self::Bytes4096),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockDeviceInfo {
    /// Unique in this boot, such as `nvme0n1`.
    pub name: String,
    pub model: String,
    pub serial_number: String,
    /// The unit in which the device is addressed.
    pub sector_size: SectorSize,
    /// At least one.
    pub sector_count: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockError {
    /// The length of the data isn't a multiple of the sector size.
    PartialSector,
    OutOfRange,
    /// The device refused the request or failed at it. The number is its status, for the log.
    Device(u32),
    /// The device didn't answer in time, also after it was reset.
    TimedOut,
    /// The disk was reset and may have been without power, so writes from before may be missing
    /// although they succeeded.
    WritesLost,
    /// The device has failed for good.
    Unavailable,
}

impl fmt::Display for BlockError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PartialSector => formatter.write_str("the length is not a multiple of a sector"),
            Self::OutOfRange => formatter.write_str("the request goes past the end of the device"),
            Self::Device(status) => write!(formatter, "the device reported status {status:#x}"),
            Self::TimedOut => formatter.write_str("the device did not answer in time"),
            Self::WritesLost => {
                formatter.write_str("writes may have been lost before they were flushed")
            }
            Self::Unavailable => formatter.write_str("the device has failed"),
        }
    }
}

/// A disk. Threads can use it at the same time, and each call returns once the device has finished.
/// The order of requests that overlap in time is up to the device.
pub trait BlockDevice: Send + Sync {
    fn info(&self) -> &BlockDeviceInfo;

    /// Only [`Self::read`] calls this. `buffer` holds whole sectors, at least one, that all exist.
    fn read_sectors(&self, first_sector: u64, buffer: &mut [u8]) -> Result<(), BlockError>;

    /// Only [`Self::write`] calls this, with the same guarantees.
    fn write_sectors(&self, first_sector: u64, data: &[u8]) -> Result<(), BlockError>;

    /// Returns once everything written so far would survive a loss of power. After any error, all
    /// writes since the last flush that succeeded may be missing and must be repeated. If there
    /// were any, and the disk was reset since then or a flush has failed, the next flush gives
    /// [`BlockError::WritesLost`], but only once. So one owner must do all flushes of a disk, one
    /// after another.
    fn flush(&self) -> Result<(), BlockError>;

    /// Fills `buffer`, which can have any address and any number of whole sectors. Its contents are
    /// undefined after an error.
    fn read(&self, first_sector: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        check_request(self.info(), first_sector, buffer.len())?;
        if buffer.is_empty() { Ok(()) } else { self.read_sectors(first_sector, buffer) }
    }

    /// Writes whole sectors. After an error any of them may have been written.
    fn write(&self, first_sector: u64, data: &[u8]) -> Result<(), BlockError> {
        check_request(self.info(), first_sector, data.len())?;
        if data.is_empty() { Ok(()) } else { self.write_sectors(first_sector, data) }
    }
}

fn check_request(
    info: &BlockDeviceInfo,
    first_sector: u64,
    byte_length: usize,
) -> Result<(), BlockError> {
    let sector_size = info.sector_size.bytes();
    if !byte_length.is_multiple_of(sector_size) {
        return Err(BlockError::PartialSector);
    }
    first_sector
        .checked_add((byte_length / sector_size) as u64)
        .filter(|end| *end <= info.sector_count)
        .map(|_| ())
        .ok_or(BlockError::OutOfRange)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_must_be_whole_sectors_inside_the_device() {
        let info = |sector_size| BlockDeviceInfo {
            name: String::new(),
            model: String::new(),
            serial_number: String::new(),
            sector_size,
            sector_count: 100,
        };
        let small = info(SectorSize::Bytes512);
        for (first, length, expected) in [
            (0, 512 * 100, Ok(())),
            (99, 512, Ok(())),
            (100, 0, Ok(())),
            (0, 511, Err(BlockError::PartialSector)),
            (0, 513, Err(BlockError::PartialSector)),
            (100, 512, Err(BlockError::OutOfRange)),
            (99, 1024, Err(BlockError::OutOfRange)),
            (101, 0, Err(BlockError::OutOfRange)),
            (u64::MAX, 512, Err(BlockError::OutOfRange)),
        ] {
            assert_eq!(check_request(&small, first, length), expected, "{length} at {first}");
        }
        let large = info(SectorSize::Bytes4096);
        assert_eq!(check_request(&large, 99, 4096), Ok(()));
        assert_eq!(check_request(&large, 99, 512), Err(BlockError::PartialSector));
        assert_eq!(check_request(&large, 99, 8192), Err(BlockError::OutOfRange));
    }
}
