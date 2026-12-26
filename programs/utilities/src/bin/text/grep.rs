//! The command `grep`.
#![cfg_attr(target_os = "none", no_std, no_main)]

utilities::utility!("grep", utilities::system::grep);
