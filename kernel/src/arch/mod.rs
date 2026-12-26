//! What is specific to x86_64: segment and interrupt tables, exception and interrupt
//! entry, the local and I/O APICs, port I/O.
//!
//! Descriptor encodings and the exception report also build on the host, where they are tested.

pub mod apic;
pub mod descriptors;
pub mod exception;
pub mod io_apic;
pub mod user;

#[cfg(target_os = "none")]
pub mod context;
#[cfg(target_os = "none")]
pub mod control;
#[cfg(target_os = "none")]
mod cpu;
#[cfg(target_os = "none")]
mod entry;
#[cfg(target_os = "none")]
mod fpu;
#[cfg(target_os = "none")]
pub mod mmu;
#[cfg(target_os = "none")]
mod pic;
#[cfg(target_os = "none")]
mod random;
#[cfg(target_os = "none")]
mod tables;
#[cfg(target_os = "none")]
mod user_copy;

#[cfg(target_os = "none")]
pub use cpu::{
    are_interrupts_enabled, disable_interrupts, enable_interrupts, halt_forever,
    physical_address_limit, read_port, read_port_u32, read_time_stamp_counter, request_reschedule,
    wait_for_interrupt, write_port,
};
#[cfg(all(target_os = "none", feature = "guest-tests"))]
pub use cpu::{raise_interrupt, raise_nmi, write_port_u16};
#[cfg(target_os = "none")]
pub use random::hardware_random;
#[cfg(target_os = "none")]
pub use tables::{EXCEPTION_STACK_SIZE, ExceptionStackTops, set_exception_stacks};
#[cfg(all(target_os = "none", feature = "guest-tests"))]
pub use tables::{exception_stack_tops, shorten_interrupt_table};
#[cfg(target_os = "none")]
pub use user_copy::copy_user_bytes;

/// Replaces the firmware's segment and interrupt tables with the kernel's and silences the legacy
/// interrupt controller. From here on every exception is reported, using the FPU is one, and no
/// control state comes from the firmware except for the page tables.
#[cfg(target_os = "none")]
pub fn init() {
    tables::load();
    pic::remap_and_mask();
    control::init();
    fpu::init();
}
