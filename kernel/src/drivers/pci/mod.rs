//! PCI Express: finding functions, their registers and their interrupts.

pub mod bar;
pub mod capability;
pub mod config;
pub mod enumerate;
pub mod message;

#[cfg(target_os = "none")]
mod device;

#[cfg(target_os = "none")]
pub use device::{InterruptKind, PciDevice, PciError};
pub use enumerate::{Class, FunctionInfo};
