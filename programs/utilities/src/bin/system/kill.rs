//! The command `kill`.
#![cfg_attr(target_os = "none", no_std, no_main)]

utilities::utility!("kill", utilities::system::kill);
