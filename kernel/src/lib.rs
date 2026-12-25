//! The MarrowOS kernel. Modules that touch hardware exist only on the kernel target; the rest
//! also builds on the host, where it is unit tested.
#![cfg_attr(not(test), no_std)]

#[cfg(all(target_os = "none", feature = "guest-tests"))]
extern crate alloc;

pub mod acpi_tables;
pub mod arch;
pub mod console;
pub mod framebuffer;
#[cfg(any(test, feature = "guest-tests"))]
pub mod guest_tests;
pub mod handoff;
pub mod memory;
pub mod memory_summary;
pub mod process;
pub mod serial;
pub mod sync;
pub mod task;
pub mod time;

#[cfg(target_os = "none")]
pub mod boot;
#[cfg(target_os = "none")]
pub mod interrupts;
#[cfg(target_os = "none")]
pub mod log;
#[cfg(target_os = "none")]
pub mod programs;
#[cfg(target_os = "none")]
pub mod syscall;
