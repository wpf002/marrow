//! The utilities. What they compute is in modules that are tested on the host, and what they do with
//! files and processes only exists on MarrowOS.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod commands;
pub mod modes;
pub mod network;
pub mod numbers;
pub mod options;
pub mod text;

#[cfg(target_os = "none")]
pub mod context;
#[cfg(target_os = "none")]
pub mod system;

/// Makes `$main`, a [`context::Main`], the whole of a program with an entry in [`commands::ALL`].
#[macro_export]
macro_rules! utility {
    ($name:literal, $main:path) => {
        #[cfg(target_os = "none")]
        mod program {
            user::program!(main);

            fn main(
                arguments: &user::arguments::Arguments,
                output: &mut user::output::Output,
            ) -> Result<u8, user::output::OutputFailed> {
                $crate::context::run($name, arguments, output, $main)
            }
        }

        user::host_main!();
    };
}
