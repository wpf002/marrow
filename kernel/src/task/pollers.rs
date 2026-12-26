//! Threads that wait for several things at once.

use super::{Interrupted, WaitQueue};
use core::sync::atomic::{AtomicUsize, Ordering};
use core::time::Duration;

/// Each looks again at everything it waits for when anything has changed.
static POLLERS: WaitQueue = WaitQueue::new();
static POLLER_COUNT: AtomicUsize = AtomicUsize::new(0);

/// To be called after a change to anything that can be polled.
pub fn notify_pollers() {
    if POLLER_COUNT.load(Ordering::Relaxed) > 0 {
        POLLERS.wake_all();
    }
}

/// Waits until `is_ready` returns true, and returns false if that takes longer than `timeout`.
pub fn poll(
    timeout: Option<Duration>,
    is_ready: impl FnMut() -> bool,
) -> Result<bool, Interrupted> {
    POLLER_COUNT.fetch_add(1, Ordering::Relaxed);
    let result = POLLERS.wait_interruptibly(timeout, is_ready);
    POLLER_COUNT.fetch_sub(1, Ordering::Relaxed);
    result
}
