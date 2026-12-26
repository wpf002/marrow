//! The command `mkdir`.
#![cfg_attr(target_os = "none", no_std, no_main)]

utilities::utility!("mkdir", utilities::system::mkdir);
