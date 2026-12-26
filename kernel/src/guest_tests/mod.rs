//! Tests that run inside the booted kernel. `tools/xtask` picks one by name and judges the log.

pub mod fw_cfg;

#[cfg(target_os = "none")]
mod checks;
#[cfg(target_os = "none")]
mod drivers;
#[cfg(target_os = "none")]
mod faults;
#[cfg(target_os = "none")]
mod files;
#[cfg(target_os = "none")]
mod input;
#[cfg(target_os = "none")]
mod interrupts;
#[cfg(target_os = "none")]
mod load;
#[cfg(target_os = "none")]
mod network;
#[cfg(target_os = "none")]
mod process;
#[cfg(target_os = "none")]
mod processes;
#[cfg(target_os = "none")]
mod registers;
#[cfg(target_os = "none")]
mod runner;
#[cfg(target_os = "none")]
mod storage;
#[cfg(target_os = "none")]
mod threads;
#[cfg(target_os = "none")]
mod threads_load;
#[cfg(target_os = "none")]
mod threads_waiting;
#[cfg(target_os = "none")]
mod time;
#[cfg(target_os = "none")]
mod user;
#[cfg(target_os = "none")]
mod user_access;
#[cfg(target_os = "none")]
mod user_images;

#[cfg(target_os = "none")]
pub use runner::{has_narrow_screen, hides_acpi, narrow, prepare_memory, run, runs_system};
