//! The command `cp`.
#![cfg_attr(target_os = "none", no_std, no_main)]

utilities::utility!("cp", utilities::system::cp);
