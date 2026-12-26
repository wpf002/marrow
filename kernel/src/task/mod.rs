//! Kernel threads and the scheduler.

pub mod scheduler;
pub mod sleep_lock;
pub mod table;

#[cfg(target_os = "none")]
mod pollers;
#[cfg(target_os = "none")]
mod threads;
#[cfg(target_os = "none")]
mod wait_queue;

#[cfg(target_os = "none")]
pub use pollers::{notify_pollers, poll};
#[cfg(target_os = "none")]
pub use threads::*;
#[cfg(target_os = "none")]
pub use wait_queue::{Interrupted, WaitQueue, sleep_interruptibly};
