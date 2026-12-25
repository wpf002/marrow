//! What is specific to x86_64: segment and interrupt tables, exception entry, port I/O.
//!
//! Descriptor encodings and the exception report also build on the host, where they are tested.

pub mod descriptors;
pub mod exception;

#[cfg(target_os = "none")]
mod cpu;
#[cfg(target_os = "none")]
mod entry;
#[cfg(target_os = "none")]
pub mod mmu;
#[cfg(target_os = "none")]
mod pic;
#[cfg(target_os = "none")]
mod tables;

#[cfg(target_os = "none")]
pub use cpu::{
    are_interrupts_enabled, disable_interrupts, enable_interrupts, halt_forever, read_port,
    wait_for_interrupt, write_port,
};
#[cfg(all(target_os = "none", feature = "guest-tests"))]
pub use cpu::{raise_nmi, write_port_u16};
#[cfg(target_os = "none")]
pub use tables::{EXCEPTION_STACK_SIZE, ExceptionStackTops, set_exception_stacks};
#[cfg(all(target_os = "none", feature = "guest-tests"))]
pub use tables::{exception_stack_tops, shorten_interrupt_table};

/// Replaces the firmware's segment and interrupt tables with the kernel's and silences the legacy
/// interrupt controller. From here on every exception is reported.
#[cfg(target_os = "none")]
pub fn init() {
    tables::load();
    pic::remap_and_mask();
}
