//! The MarrowOS kernel. Modules that touch hardware exist only on the kernel target; the rest
//! also builds on the host, where it is unit tested.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod acpi_tables;
pub mod arch;
pub mod console;
pub mod descriptors;
pub mod drivers;
pub mod framebuffer;
pub mod fs;
#[cfg(any(test, feature = "guest-tests"))]
pub mod guest_tests;
pub mod handoff;
pub mod memory;
pub mod memory_summary;
pub mod process;
pub mod serial;
pub mod sync;
pub mod task;
pub mod terminal;
pub mod time;

#[cfg(target_os = "none")]
pub mod boot;
#[cfg(target_os = "none")]
pub mod interrupts;
#[cfg(target_os = "none")]
pub mod log;
#[cfg(target_os = "none")]
pub mod net;
#[cfg(target_os = "none")]
pub mod programs;
#[cfg(target_os = "none")]
pub mod random_numbers;
#[cfg(target_os = "none")]
pub mod syscall;
