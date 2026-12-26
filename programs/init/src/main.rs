//! The first process. It keeps a shell running and waits for every process that has lost its parent.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use core::time::Duration;
    use user::arguments::Arguments;
    use user::error_line;
    use user::message::describe;
    use user::output::{Output, OutputFailed};
    use user::process::{Command, Group, WaitLimit, wait_any};
    use user::system::{clock, sleep};

    user::program!(main);

    const SHELL: &str = "/bin/sh";
    /// Between two starts of the shell, so one that ends at once doesn't take all of the CPU.
    const SHORTEST_RUN: Duration = Duration::from_secs(1);

    fn main(_arguments: &Arguments, _output: &mut Output) -> Result<u8, OutputFailed> {
        let mut last_error = None;
        loop {
            let started = clock();
            match Command::new(SHELL, "sh").group(Group::New).in_foreground(true).start() {
                Ok(shell) => {
                    last_error = None;
                    wait_for(shell);
                    error_line!("init: the shell ended, starting it again");
                }
                Err(error) => {
                    // It is tried again every second, which is too often to say the same.
                    if last_error != Some(error) {
                        error_line!("init: can't start {SHELL}: {}", describe(error));
                    }
                    last_error = Some(error);
                }
            }
            wait_until(started + SHORTEST_RUN);
        }
    }

    /// Returns once this child has ended. Others that end before are waited for as well.
    fn wait_for(child: u64) {
        while let Ok(ended) = wait_any(WaitLimit::Forever) {
            if ended.is_some_and(|(process, _)| process == child) {
                break;
            }
        }
    }

    fn wait_until(deadline: Duration) {
        while let Some(rest) = deadline.checked_sub(clock()).filter(|rest| !rest.is_zero()) {
            // Fails if there is no child.
            if wait_any(WaitLimit::AtMost(rest)).is_err() {
                sleep(rest);
            }
        }
    }
}

user::host_main!();
