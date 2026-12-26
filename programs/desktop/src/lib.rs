//! What the desktop and its programs share: controls, dialogs, and the grid of the terminal.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod controls;
pub mod dialog;
pub mod field;
pub mod grid;
pub mod list;
#[cfg(target_os = "none")]
pub mod pixels;
#[cfg(target_os = "none")]
pub mod window;
