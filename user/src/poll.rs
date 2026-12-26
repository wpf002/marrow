//! Waiting for several descriptors at once.

use crate::system::{WaitLimit, call};
use abi::{Call, Error, RawPollEntry, Readiness};

pub fn entry(descriptor: u32, wanted: Readiness) -> RawPollEntry {
    RawPollEntry { descriptor, wanted: wanted.bits(), ready: 0 }
}

/// Waits until at least one entry is ready or the time is over. Returns how many are.
pub fn poll(entries: &mut [RawPollEntry], limit: WaitLimit) -> Result<usize, Error> {
    let arguments = [entries.as_mut_ptr() as u64, entries.len() as u64, limit.nanoseconds()];
    // SAFETY: the kernel reads and writes only `entries`, which are borrowed for this alone, and every
    // value of their fields is valid.
    unsafe { call(Call::Poll, arguments) }.map(|count| count as usize)
}
