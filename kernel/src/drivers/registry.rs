//! The disks and network cards that drivers have set up.

use super::block::BlockDevice;
use super::network::NetworkDevice;
use crate::sync::SpinLock;
use alloc::sync::Arc;
use alloc::vec::Vec;

static BLOCK_DEVICES: SpinLock<Vec<Arc<dyn BlockDevice>>> = SpinLock::new(Vec::new());
static NETWORK_DEVICES: SpinLock<Vec<Arc<dyn NetworkDevice>>> = SpinLock::new(Vec::new());

pub fn register_block_device(device: Arc<dyn BlockDevice>) {
    BLOCK_DEVICES.lock().push(device);
}

/// All disks, in the order in which they were found.
pub fn block_devices() -> Vec<Arc<dyn BlockDevice>> {
    BLOCK_DEVICES.lock().clone()
}

pub fn register_network_device(device: Arc<dyn NetworkDevice>) {
    NETWORK_DEVICES.lock().push(device);
}

/// All network cards, in the order in which they were found.
pub fn network_devices() -> Vec<Arc<dyn NetworkDevice>> {
    NETWORK_DEVICES.lock().clone()
}
