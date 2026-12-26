//! The command `ps`.
#![cfg_attr(target_os = "none", no_std, no_main)]

utilities::utility!("ps", utilities::system::ps);
