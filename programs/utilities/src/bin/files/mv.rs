//! The command `mv`.
#![cfg_attr(target_os = "none", no_std, no_main)]

utilities::utility!("mv", utilities::system::mv);
