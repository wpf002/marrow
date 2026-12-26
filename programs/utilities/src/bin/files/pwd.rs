//! The command `pwd`.
#![cfg_attr(target_os = "none", no_std, no_main)]

utilities::utility!("pwd", utilities::system::pwd);
