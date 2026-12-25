//! The Intel 82574L network card, from its datasheet.

pub mod rings;

use super::pci::FunctionInfo;

#[cfg(target_os = "none")]
mod driver;
#[cfg(target_os = "none")]
pub use driver::attach;

/// Its relatives need other steps for their physical layer, so none of them is claimed.
pub fn is_82574(function: &FunctionInfo) -> bool {
    const INTEL: u16 = 0x8086;
    const ETHERNET_82574L: u16 = 0x10d3;
    (function.vendor, function.device) == (INTEL, ETHERNET_82574L)
}
