//! Shows that programs run. The kernel starts it during boot.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    user::entry_point!(main);

    fn main(_argument: u64) -> i32 {
        user::system::log(b"Hello from user space");
        0
    }
}

user::host_main!();
