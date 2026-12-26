//! The command `tail`.
#![cfg_attr(target_os = "none", no_std, no_main)]

utilities::utility!("tail", utilities::system::tail);
