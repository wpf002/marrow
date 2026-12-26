//! The command `admin`. Its file belongs to the system and runs as it, whoever starts it.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use abi::ExitStatus;
    use account_programs::prompt::confirm_administrator;
    use alloc::borrow::Cow;
    use user::arguments::Arguments;
    use user::error_line;
    use user::message::{Ending, describe};
    use user::output::{Output, OutputFailed};
    use user::process::{Command, wait};

    extern crate alloc;

    user::program!(main);

    const COMMANDS: &str = "/bin/";
    const REFUSED: u8 = 1;
    const WRONG_USE: u8 = 2;
    const NOT_STARTED: u8 = 126;

    fn main(arguments: &Arguments, output: &mut Output) -> Result<u8, OutputFailed> {
        let Some((&command, rest)) = arguments.rest.split_first() else {
            error_line!("Usage: admin COMMAND [ARGUMENT...]");
            return Ok(WRONG_USE);
        };
        if let Err(reason) = confirm_administrator(output) {
            error_line!("admin: {reason}");
            return Ok(REFUSED);
        }
        let path = if command.contains('/') {
            Cow::Borrowed(command)
        } else {
            Cow::Owned(alloc::format!("{COMMANDS}{command}"))
        };
        match Command::new(&path, command).arguments(rest).start().and_then(wait) {
            Ok(ExitStatus::Exited(code)) => Ok(code as u8),
            Ok(ending) => {
                error_line!("admin: {command}: {}", Ending(ending));
                Ok(REFUSED)
            }
            Err(error) => {
                error_line!("admin: {command}: {}", describe(error));
                Ok(NOT_STARTED)
            }
        }
    }
}

user::host_main!();
