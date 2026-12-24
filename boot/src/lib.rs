//! The parts of the loader that don't touch firmware or hardware, so they can be unit tested on
//! the host.
#![no_std]

extern crate alloc;

pub mod acpi;
pub mod display;
pub mod elf;
pub mod paging;
pub mod plan;
pub mod regions;
