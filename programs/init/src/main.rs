//! The first process. It keeps the desktop and the login running and waits for every process that
//! has lost its parent.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(any(target_os = "none", test))]
mod program;

#[cfg(target_os = "none")]
mod start {
    use crate::program::Program;
    use abi::{Error, ExitStatus, RawStartRequest};
    use account_programs::store;
    use core::time::Duration;
    use user::arguments::Arguments;
    use user::error_line;
    use user::files::File;
    use user::message::{Ending, describe};
    use user::output::{Output, OutputFailed};
    use user::process::{Command, Group, Session, WaitLimit, wait_any};
    use user::system::{clock, sleep};

    user::program!(main);

    const STARTUP: &str = "/system/startup";
    const SHELL_ONLY: &[u8] = b"shell";
    const MOST_FAILURES: u32 = 3;
    /// How the desktop ends on a machine without a screen.
    const NO_SCREEN: i32 = 3;
    const NO_CHILD_PAUSE: Duration = Duration::from_secs(1);

    /// What runs all the time.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Role {
        /// A shell of the system at the terminal, and nothing else.
        Shell,
        Login,
        Desktop,
    }

    impl Role {
        fn path(self) -> &'static str {
            match self {
                Self::Shell => "/bin/sh",
                Self::Login => "/bin/login",
                Self::Desktop => "/bin/desktop",
            }
        }

        fn start(self) -> Result<u64, Error> {
            let name = self.path().trim_start_matches("/bin/");
            let command = Command::new(self.path(), name).group(Group::New);
            match self {
                Self::Shell => command.in_foreground(true),
                Self::Login => command.in_foreground(true).session(Session::New),
                // Without the terminal as its input, and in a session of its own, no key at the
                // terminal ends it.
                Self::Desktop => {
                    command.streams([RawStartRequest::NO_DESCRIPTOR, 1, 2]).session(Session::New)
                }
            }
            .start()
        }
    }

    fn main(_arguments: &Arguments, _output: &mut Output) -> Result<u8, OutputFailed> {
        // Without this nobody can log in, but the login says why, and init has to go on.
        if let Err(error) = store::prepare() {
            error_line!("init: can't prepare the accounts: {}", describe(error));
        }
        if is_shell_only() {
            keep_running(&mut [(Role::Shell, Program::new(None))])
        } else {
            keep_running(&mut [
                (Role::Desktop, Program::new(Some(MOST_FAILURES))),
                (Role::Login, Program::new(None)),
            ])
        }
    }

    fn keep_running(programs: &mut [(Role, Program)]) -> ! {
        let mut last_error = None;
        loop {
            for (role, program) in programs.iter_mut() {
                if program.next_start().is_some_and(|start| start <= clock()) {
                    start(*role, program, &mut last_error);
                }
            }
            let next = programs.iter().filter_map(|(_, program)| program.next_start()).min();
            let limit = next.map_or(WaitLimit::Forever, |start| {
                WaitLimit::AtMost(start.saturating_sub(clock()))
            });
            match wait_any(limit) {
                Ok(Some((process, status))) => {
                    let ended =
                        programs.iter_mut().find(|(_, program)| program.is_process(process));
                    if let Some((role, program)) = ended {
                        note_end(*role, program, status);
                    }
                }
                Ok(None) => {}
                // There is no child, so only a start can be next.
                Err(_) => sleep(next.map_or(NO_CHILD_PAUSE, |start| start.saturating_sub(clock()))),
            }
        }
    }

    fn start(role: Role, program: &mut Program, last_error: &mut Option<(Role, Error)>) {
        match role.start() {
            Ok(process) => program.note_start(process, clock()),
            Err(error) => {
                // It is tried again every second, which is too often to say the same.
                if *last_error != Some((role, error)) {
                    error_line!("init: can't start {}: {}", role.path(), describe(error));
                }
                *last_error = Some((role, error));
                program.note_end(clock());
            }
        }
    }

    fn note_end(role: Role, program: &mut Program, status: ExitStatus) {
        if role == Role::Desktop && status == ExitStatus::Exited(NO_SCREEN) {
            program.give_up();
            return;
        }
        program.note_end(clock());
        match role {
            Role::Shell => error_line!("init: the shell ended, starting it again"),
            // It ends after each session.
            Role::Login => {}
            Role::Desktop if program.is_given_up() => {
                error_line!("init: the desktop {}, use the terminal", Ending(status));
            }
            Role::Desktop => {
                error_line!("init: the desktop {}, starting it again", Ending(status));
            }
        }
    }

    /// The test cases that need nothing but a shell ask for this. Only the system can write the file.
    fn is_shell_only() -> bool {
        let mut word = [0; SHELL_ONLY.len()];
        File::open_to_read(STARTUP)
            .and_then(|file| file.read_all(&mut word))
            .is_ok_and(|_| word == SHELL_ONLY)
    }
}

user::host_main!();
