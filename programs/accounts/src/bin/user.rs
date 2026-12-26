//! The command `user`. Its file belongs to the system and runs as it, whoever starts it.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use account_programs::prompt::{
        Refused, ask_new_password, caller, confirm_administrator, confirm_caller,
    };
    use account_programs::request::Failure;
    use account_programs::{attempts, store};
    use accounts::is_name;
    use user::arguments::Arguments;
    use user::error_line;
    use user::output::{Output, OutputFailed};
    use user::print;

    user::program!(main);

    const FAILED: u8 = 1;
    const WRONG_USE: u8 = 2;

    fn main(arguments: &Arguments, output: &mut Output) -> Result<u8, OutputFailed> {
        let result = match arguments.rest[..] {
            [] | ["list"] => list(output),
            ["add", name] => add(output, name),
            ["remove", name] => remove(output, name),
            ["password"] => change_own_password(output),
            ["password", name] => change_password(output, name),
            _ => {
                error_line!("Usage: user [list | add NAME | remove NAME | password [NAME]]");
                return Ok(WRONG_USE);
            }
        };
        Ok(match result {
            Ok(()) => 0,
            Err(reason) => {
                error_line!("user: {reason}");
                FAILED
            }
        })
    }

    fn list(output: &mut Output) -> Result<(), Refused> {
        for account in store::read_accounts()?.iter() {
            let role = if account.is_administrator { "  administrator" } else { "" };
            print!(output, "{}  {}{role}\n", account.user, account.name)?;
        }
        Ok(())
    }

    fn add(output: &mut Output, name: &str) -> Result<(), Refused> {
        if !is_name(name) {
            return Err(Failure::BadName.into());
        }
        confirm_administrator(output)?;
        let password = ask_new_password(output)?.ok_or(Failure::Different)?;
        attempts::create_next(name, password.as_bytes())?;
        Ok(())
    }

    fn remove(output: &mut Output, name: &str) -> Result<(), Refused> {
        confirm_administrator(output)?;
        attempts::remove(name)?;
        print!(output, "{} stays\n", store::home(name))?;
        Ok(())
    }

    fn change_own_password(output: &mut Output) -> Result<(), Refused> {
        let account = caller()?.ok_or(Refused::NoAccount)?;
        confirm_caller(output, &account)?;
        set_password(output, &account.name)
    }

    fn change_password(output: &mut Output, name: &str) -> Result<(), Refused> {
        confirm_administrator(output)?;
        set_password(output, name)
    }

    fn set_password(output: &mut Output, name: &str) -> Result<(), Refused> {
        let password = ask_new_password(output)?.ok_or(Failure::Different)?;
        attempts::change_password(name, password.as_bytes())?;
        Ok(())
    }
}

user::host_main!();
