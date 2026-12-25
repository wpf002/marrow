//! The network card of virtual machines, from the virtio 1.2 specification.

pub mod layout;
pub mod queue;

use super::pci::FunctionInfo;

#[cfg(target_os = "none")]
mod driver;
#[cfg(target_os = "none")]
mod transport;
#[cfg(target_os = "none")]
pub use driver::attach;

/// The second kind also has an older interface. It is refused later if that is its only one.
pub fn is_network_card(function: &FunctionInfo) -> bool {
    const VIRTIO: u16 = 0x1af4;
    const NETWORK_CARD: u16 = 0x1041;
    const TRANSITIONAL_NETWORK_CARD: u16 = 0x1000;
    function.vendor == VIRTIO
        && [NETWORK_CARD, TRANSITIONAL_NETWORK_CARD].contains(&function.device)
}
