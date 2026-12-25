//! Sleeps and exits as its argument says.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use abi::Call;
    use core::time::Duration;
    use user::system;
    use usertests::exiter;

    user::entry_point!(main);

    fn main(argument: u64) -> i32 {
        /// Must not become part of the exit code.
        const GARBAGE: u64 = 0xdead_beef << 32;
        let (milliseconds, code) = exiter::from_argument(argument);
        match milliseconds {
            0 => {}
            exiter::FOREVER => system::sleep(Duration::MAX),
            milliseconds => system::sleep(Duration::from_millis(milliseconds.into())),
        }
        // SAFETY: nothing is left to use the memory of the process.
        let result = unsafe {
            system::syscall(Call::Exit as u64, [GARBAGE | u64::from(code as u32), 1, 2, 3, 4, 5])
        };
        panic!("exit returned {result:#x}")
    }
}

user::host_main!();
