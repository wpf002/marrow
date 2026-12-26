//! Asks somebody at the terminal.

use crate::password::Hidden;
use crate::request::Failure;
use crate::{attempts, store};
use abi::{Error, SYSTEM_USER};
use accounts::Account;
use alloc::string::String;
use core::fmt;
use user::input::Input;
use user::message::describe;
use user::output::{Output, OutputFailed};
use user::print;
use user::streams::{Stream, standard};
use user::system::user_id;
use user::terminal::read_secret;

/// The longest line of a terminal and its line feed.
const LINE_BYTES: usize = 1025;

pub type Password = Hidden<LINE_BYTES>;

/// Why there is no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Silence {
    /// Ctrl+C or Ctrl+D.
    Cancelled,
    /// The input isn't a terminal, or it is gone.
    Failed(Error),
}

impl From<OutputFailed> for Silence {
    fn from(OutputFailed: OutputFailed) -> Self {
        Self::Failed(Error::BrokenPipe)
    }
}

impl From<Error> for Silence {
    fn from(error: Error) -> Self {
        if error == Error::Interrupted { Self::Cancelled } else { Self::Failed(error) }
    }
}

pub fn ask_name(output: &mut Output) -> Result<String, Silence> {
    print!(output, "Name: ")?;
    output.flush()?;
    let mut line = alloc::vec::Vec::new();
    if !Input::standard()?.read_line(&mut line)? {
        return Err(Silence::Cancelled);
    }
    // What isn't text is no name either.
    Ok(String::from_utf8(line).unwrap_or_default().trim().into())
}

/// The terminal doesn't show what is typed.
pub fn ask_password(output: &mut Output, prompt: &str) -> Result<Password, Silence> {
    print!(output, "{prompt}: ")?;
    output.flush()?;
    let input = standard(Stream::Input).ok_or(Error::BadDescriptor)?;
    let mut is_end = false;
    let password = Password::fill_with(|bytes| {
        let count = read_secret(&input, bytes)?;
        is_end = count == 0;
        Ok(count - usize::from(bytes[..count].ends_with(b"\n")))
    })?;
    if is_end { Err(Silence::Cancelled) } else { Ok(password) }
}

/// Asks twice. `None` if the answers differ.
pub fn ask_new_password(output: &mut Output) -> Result<Option<Password>, Silence> {
    let password = ask_password(output, "New Password")?;
    let again = ask_password(output, "Repeat Password")?;
    Ok((password.as_bytes() == again.as_bytes()).then_some(password))
}

/// Why somebody may not do what they asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    NotAdministrator,
    /// The program was started by the system or by a user whose account is gone.
    NoAccount,
    Silent(Silence),
    Failed(Failure),
}

impl From<Silence> for Refused {
    fn from(silence: Silence) -> Self {
        Self::Silent(silence)
    }
}

impl From<OutputFailed> for Refused {
    fn from(failed: OutputFailed) -> Self {
        Self::Silent(failed.into())
    }
}

impl From<Failure> for Refused {
    fn from(failure: Failure) -> Self {
        Self::Failed(failure)
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAdministrator => formatter.write_str("only for administrators"),
            Self::NoAccount => formatter.write_str("no account"),
            Self::Silent(Silence::Cancelled) => formatter.write_str("cancelled"),
            Self::Silent(Silence::Failed(error)) => formatter.write_str(describe(*error)),
            Self::Failed(failure) => write!(formatter, "{failure}"),
        }
    }
}

fn starter() -> u32 {
    let (_, starter) = user_id();
    starter
}

/// The account of the user who started this program. The system has none.
pub fn caller() -> Result<Option<Account>, Failure> {
    Ok(store::read_accounts()?.find_user(starter()).cloned())
}

/// Asks the caller for their own password.
pub fn confirm_caller(output: &mut Output, account: &Account) -> Result<(), Refused> {
    let password = ask_password(output, "Your Password")?;
    attempts::verify(&account.name, password.as_bytes())?;
    Ok(())
}

/// The system needs no password.
pub fn confirm_administrator(output: &mut Output) -> Result<(), Refused> {
    if starter() == SYSTEM_USER {
        return Ok(());
    }
    let account = caller()?.ok_or(Refused::NoAccount)?;
    if !account.is_administrator {
        return Err(Refused::NotAdministrator);
    }
    confirm_caller(output, &account)
}
