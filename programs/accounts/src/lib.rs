//! What the programs for accounts and logins share. All of it runs as the system.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod request;

#[cfg(target_os = "none")]
pub mod attempts;
#[cfg(target_os = "none")]
pub mod password;
#[cfg(target_os = "none")]
pub mod prompt;
#[cfg(target_os = "none")]
pub mod store;
