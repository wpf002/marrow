//! Computes without making a call.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use core::arch::asm;
    use usertests::spinner;

    user::entry_point!(main);

    fn main(rounds: u64) -> i32 {
        if rounds == spinner::FOREVER {
            user::log!("{}", spinner::STARTED);
        }
        // Starting at 0 wraps around, which takes centuries.
        // SAFETY: the loop changes only its registers.
        let pattern = unsafe {
            let pattern: u64;
            asm!("2: dec {rounds}", "jnz 2b", rounds = inout(reg) rounds => _,
            inout("r15") spinner::PATTERN => pattern, options(nomem, nostack));
            pattern
        };
        assert_eq!(pattern, spinner::PATTERN);
        spinner::EXIT_CODE
    }
}

user::host_main!();
