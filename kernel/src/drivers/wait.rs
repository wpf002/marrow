//! Waiting for hardware, never without a limit.

use crate::{task, time};
use core::time::Duration;

/// Most answers come within this time, and then the thread doesn't give up the CPU.
const BUSY_WAIT: Duration = Duration::from_micros(50);
const POLL_INTERVAL: Duration = Duration::from_millis(1);

/// Polls `condition` until it holds or `timeout` has passed. Returns its last result. Only for
/// threads that hold no lock. Between polls the thread sleeps until a timer tick.
pub fn wait_for(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let start = time::now();
    loop {
        // Taken before the check, so the condition is checked once more after the time is up.
        let elapsed = time::now().duration_since(start);
        if condition() {
            return true;
        }
        if elapsed >= timeout {
            return false;
        }
        if elapsed >= BUSY_WAIT {
            task::sleep(POLL_INTERVAL);
        }
    }
}

/// Keeps the CPU busy for at least `duration`, which must be short. For delays that hardware asks
/// for between two accesses.
pub fn delay(duration: Duration) {
    let start = time::now();
    while time::now().duration_since(start) < duration {
        core::hint::spin_loop();
    }
}
