//! The login at a terminal. It ends after each session, and `init` starts it again.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use account_programs::prompt::{Silence, ask_name, ask_new_password, ask_password};
    use account_programs::request::Failure;
    use account_programs::{attempts, store};
    use alloc::string::String;
    use user::arguments::Arguments;
    use user::error_line;
    use user::filesystem::set_current_directory;
    use user::message::describe;
    use user::output::{Output, OutputFailed};
    use user::print;
    use user::process::{Command, Group, Session, wait};

    extern crate alloc;

    user::program!(main);

    const SHELL: &str = "/bin/sh";
    const FAILED: u8 = 1;

    fn main(_arguments: &Arguments, output: &mut Output) -> Result<u8, OutputFailed> {
        loop {
            print!(output, "\n")?;
            match attempt(output) {
                Ok(Ok((name, user))) => return Ok(run_session(&name, user)),
                Ok(Err(failure)) => error_line!("login: {failure}"),
                Err(Silence::Cancelled) => {}
                Err(Silence::Failed(error)) => {
                    error_line!("login: {}", describe(error));
                    return Ok(FAILED);
                }
            }
        }
    }

    /// Gives the name and the number of somebody who may log in.
    fn attempt(output: &mut Output) -> Result<Result<(String, u32), Failure>, Silence> {
        let is_new = match attempts::is_new_system() {
            Ok(is_new) => is_new,
            Err(failure) => {
                error_line!("login: {failure}");
                return Err(Silence::Failed(abi::Error::Corrupted));
            }
        };
        if !is_new {
            let name = ask_name(output)?;
            let password = ask_password(output, "Password")?;
            let account = attempts::verify(&name, password.as_bytes());
            return Ok(account.map(|account| (account.name, account.user)));
        }
        print!(output, "Create Account\n")?;
        let name = ask_name(output)?;
        let Some(password) = ask_new_password(output)? else {
            return Ok(Err(Failure::Different));
        };
        Ok(attempts::create_first(&name, password.as_bytes()).map(|user| (name, user)))
    }

    /// Runs a shell as the user until it ends. The kernel then ends what is left of the session.
    fn run_session(name: &str, user: u32) -> u8 {
        if let Err(error) = set_current_directory(&store::home(name)) {
            error_line!("login: {}: {}", store::home(name), describe(error));
        }
        let shell = Command::new(SHELL, "sh")
            .user(user)
            .session(Session::New)
            .group(Group::New)
            .in_foreground(true)
            .start();
        match shell.and_then(wait) {
            Ok(_) => 0,
            Err(error) => {
                error_line!("login: {SHELL}: {}", describe(error));
                FAILED
            }
        }
    }
}

user::host_main!();
