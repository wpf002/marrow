//! The command `cat`.
#![cfg_attr(target_os = "none", no_std, no_main)]

utilities::utility!("cat", utilities::system::cat);
