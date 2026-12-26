//! The command `hexdump`.
#![cfg_attr(target_os = "none", no_std, no_main)]

utilities::utility!("hexdump", utilities::system::hexdump);
