//! The command `ls`.
#![cfg_attr(target_os = "none", no_std, no_main)]

utilities::utility!("ls", utilities::system::ls);
