//! The command `ping`.
#![cfg_attr(target_os = "none", no_std, no_main)]

utilities::utility!("ping", utilities::system::ping);
