//! The terminal that programs know as a descriptor: keys go in, and text comes out.
//!
//! Its input is every keyboard and the serial port, and its output is the screen and the serial port.
//! [`state::State`] knows nothing of these. A program that reads edits the line on its own thread. What
//! programs and the editor write goes into a buffer, which a thread of the kernel empties.

pub mod keyboard;
pub mod output;
pub mod state;

#[cfg(target_os = "none")]
mod device;
#[cfg(target_os = "none")]
mod serial_input;
#[cfg(target_os = "none")]
pub use device::*;
