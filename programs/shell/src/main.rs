//! The command `sh`.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
user::program!(shell::main);

user::host_main!();
