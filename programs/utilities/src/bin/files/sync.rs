//! The command `sync`.
#![cfg_attr(target_os = "none", no_std, no_main)]

utilities::utility!("sync", utilities::system::sync);
