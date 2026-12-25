//! Why a driver can't use its device.

use super::dma::OutOfDmaMemory;
use super::pci::PciError;
use crate::task::SpawnError;
use core::fmt;

/// Why a device can't be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriverError {
    Pci(PciError),
    /// The device didn't get to what the text names in time.
    TimedOut(&'static str),
    /// The device lacks something, or has something that the driver can't handle.
    Unsupported(&'static str),
    /// The device said something that can't be right.
    Invalid(&'static str),
    /// The device refused or failed a command.
    Failed(&'static str),
    DmaMemory(OutOfDmaMemory),
    Thread(SpawnError),
    NoInterruptLine,
}

impl fmt::Display for DriverError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pci(error) => write!(formatter, "{error}"),
            Self::TimedOut(what) => write!(formatter, "timed out: {what}"),
            Self::Unsupported(what) => write!(formatter, "not supported: {what}"),
            Self::Invalid(what) => write!(formatter, "invalid: {what}"),
            Self::Failed(what) => write!(formatter, "failed: {what}"),
            Self::DmaMemory(error) => write!(formatter, "{error}"),
            Self::Thread(error) => write!(formatter, "{error}"),
            Self::NoInterruptLine => formatter.write_str("no interrupt vector is left"),
        }
    }
}

impl From<PciError> for DriverError {
    fn from(error: PciError) -> Self {
        Self::Pci(error)
    }
}

impl From<OutOfDmaMemory> for DriverError {
    fn from(error: OutOfDmaMemory) -> Self {
        Self::DmaMemory(error)
    }
}

impl From<SpawnError> for DriverError {
    fn from(error: SpawnError) -> Self {
        Self::Thread(error)
    }
}
