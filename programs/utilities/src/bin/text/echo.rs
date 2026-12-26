//! The command `echo`.
#![cfg_attr(target_os = "none", no_std, no_main)]

utilities::utility!("echo", utilities::system::echo);
