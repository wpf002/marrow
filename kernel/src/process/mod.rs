//! Programs that run in ring 3, each in one thread with an address space of its own.

pub mod log_lines;
pub mod table;

pub use table::ProcessId;

#[cfg(target_os = "none")]
mod life_cycle;
#[cfg(target_os = "none")]
pub use life_cycle::*;
