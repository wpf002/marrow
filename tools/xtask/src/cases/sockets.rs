//! The cases for the network as programs see it, on the released image.

mod alone;
mod user_network;
mod virtual_network;

use std::path::Path;
use std::thread::ScopedJoinHandle;

use super::{TestCase, boot_case};
use crate::rig::Rig;

pub fn all() -> impl Iterator<Item = &'static TestCase> {
    user_network::ALL.iter().chain(alone::ALL).chain(virtual_network::ALL)
}

const VIRTIO: &str = "virtio-net-pci";
const E1000E: &str = "e1000e";
const NETDEV_ID: &str = "cable";
/// About the size that a transfer has.
const FILE_BYTES: usize = 1_000_003;

/// The session judges all that is on serial, so only the start of the boot is left to check.
const fn network_case(
    name: &'static str,
    rig: fn(&Path) -> Result<Box<dyn Rig>, String>,
) -> TestCase {
    TestCase { rig: Some(rig), ..boot_case(name, |_| Ok(())) }
}

/// Bytes without a period that a lost or repeated segment would fit into.
fn contents(seed: u32) -> Vec<u8> {
    let mut state = seed;
    let next = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 24) as u8
    };
    std::iter::repeat_with(next).take(FILE_BYTES).collect()
}

fn join<T>(thread: ScopedJoinHandle<Result<T, String>>) -> Result<T, String> {
    thread.join().map_err(|_| "a thread of the host panicked".to_owned())?
}

/// Says where the first difference is, because a megabyte is too much for a message.
fn compare(what: &str, actual: &[u8], expected: &[u8]) -> Result<(), String> {
    if actual == expected {
        return Ok(());
    }
    let place = actual.iter().zip(expected).take_while(|(actual, expected)| actual == expected);
    let (place, length, wanted) = (place.count(), actual.len(), expected.len());
    Err(format!("{what}: {length} bytes instead of {wanted}, different from byte {place} on"))
}
