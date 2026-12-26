//! The command `rm`.
#![cfg_attr(target_os = "none", no_std, no_main)]

utilities::utility!("rm", utilities::system::rm);
