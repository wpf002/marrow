//! The xHCI host controller (specification 1.2).
//!
//! One thread for each controller does everything: it handles events, watches the ports, sets up
//! devices and talks to them. While it waits for one device it goes on handling the events of the
//! others. So nothing here needs a lock, and a slow device doesn't hold up a keyboard.

pub mod back_off;
pub mod contexts;
pub mod registers;
pub mod rings;
pub mod trb;

#[cfg(target_os = "none")]
mod commands;
#[cfg(target_os = "none")]
mod controller;
#[cfg(target_os = "none")]
mod device;
#[cfg(target_os = "none")]
mod enumeration;
#[cfg(target_os = "none")]
mod interrupt_pipe;
#[cfg(target_os = "none")]
mod ports;
#[cfg(target_os = "none")]
mod start;

#[cfg(target_os = "none")]
pub use start::attach;

use crate::drivers::pci::{Class, FunctionInfo};

const SERIAL_BUS: u8 = 0x0c;
const USB: u8 = 0x03;
const XHCI: u8 = 0x30;

pub fn is_controller(function: &FunctionInfo) -> bool {
    function.class == Class { base: SERIAL_BUS, sub: USB, interface: XHCI }
}
