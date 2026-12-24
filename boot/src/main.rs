//! UEFI application that loads the MarrowOS kernel and hands the machine over to it.
#![cfg_attr(target_os = "uefi", no_std)]
#![cfg_attr(target_os = "uefi", no_main)]

#[cfg(target_os = "uefi")]
extern crate alloc;

#[cfg(target_os = "uefi")]
mod loader;

/// Exists so that host builds of the whole workspace link.
#[cfg(not(target_os = "uefi"))]
fn main() -> std::process::ExitCode {
    eprintln!("boot runs only as a UEFI application; build it for x86_64-unknown-uefi");
    std::process::ExitCode::FAILURE
}
