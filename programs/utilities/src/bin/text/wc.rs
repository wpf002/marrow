//! The command `wc`.
#![cfg_attr(target_os = "none", no_std, no_main)]

utilities::utility!("wc", utilities::system::wc);
