//! What `/bin/authenticate` is asked and answers.

use abi::Error;
use accounts::{LONGEST_NAME, LONGEST_PASSWORD, Refusal};
use core::fmt;

/// Longer than any request that can succeed.
pub const REQUEST_BYTES: usize = 2 * (LONGEST_NAME + LONGEST_PASSWORD);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Verify,
    /// Makes the first account.
    Create,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Request<'a> {
    pub kind: Kind,
    pub name: &'a str,
    pub password: &'a [u8],
}

impl<'a> Request<'a> {
    /// The kind, the name and the password, each followed by a zero byte.
    pub fn parse(bytes: &'a [u8]) -> Option<Self> {
        let mut fields = bytes.strip_suffix(b"\0")?.split(|&byte| byte == 0);
        let kind = match fields.next()? {
            b"verify" => Kind::Verify,
            b"create" => Kind::Create,
            _ => return None,
        };
        let name = str::from_utf8(fields.next()?).ok()?;
        let password = fields.next()?;
        fields.next().is_none().then_some(Self { kind, name, password })
    }
}

/// Why nobody is logged in or no account was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The name or the password. Which one isn't said.
    Wrong,
    Exists,
    BadName,
    BadPassword,
    /// The two answers for a new password.
    Different,
    /// Another program changes the accounts all the time.
    Busy,
    /// The home directory of an earlier account with this name has files.
    HomeInUse,
    /// The account to be removed has running processes.
    LoggedIn,
    Refused(Refusal),
    Damaged,
    System(Error),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::System(error)
    }
}

impl From<accounts::Damaged> for Failure {
    fn from(_: accounts::Damaged) -> Self {
        Self::Damaged
    }
}

impl From<Refusal> for Failure {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::BadName => Self::BadName,
            Refusal::AlreadyExists => Self::Exists,
            _ => Self::Refused(refusal),
        }
    }
}

/// The line that `/bin/authenticate` writes.
pub struct Answer(pub Result<u32, Failure>);

impl fmt::Display for Answer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let word = match self.0 {
            Ok(user) => return write!(formatter, "ok {user}"),
            Err(Failure::Wrong) => "wrong",
            Err(Failure::Exists) => "exists",
            Err(Failure::BadName) => "bad-name",
            Err(Failure::BadPassword) => "bad-password",
            Err(Failure::Busy) => "busy",
            Err(_) => "failed",
        };
        formatter.write_str(word)
    }
}

/// For people.
impl fmt::Display for Failure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Wrong => "wrong name or password",
            Self::Exists => "the name is taken",
            Self::BadName => "a name has 1 to 32 of a-z, 0-9, - and _, and begins with a letter",
            Self::BadPassword => "a password has 8 to 128 characters",
            Self::Different => "the passwords differ",
            Self::Busy => "the accounts are being changed, try again",
            Self::HomeInUse => "the home directory still has files of an earlier account",
            Self::LoggedIn => "the user is still logged in",
            Self::Refused(Refusal::LastAdministrator) => "the last administrator has to stay",
            Self::Refused(Refusal::NotFound) => "no such account",
            Self::Refused(_) => "too many accounts",
            Self::Damaged => "/system/accounts is damaged",
            Self::System(error) => user::message::describe(*error),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_has_three_fields() {
        let request = Request::parse(b"verify\0ada\0correct horse\0").unwrap();
        assert!(request.kind == Kind::Verify && request.name == "ada");
        assert_eq!(request.password, b"correct horse");
        let empty = Request::parse(b"create\0\0\0").unwrap();
        assert!(empty.kind == Kind::Create && empty.name.is_empty() && empty.password.is_empty());
    }

    #[test]
    fn other_requests_are_refused() {
        for bytes in [
            &b""[..],
            b"\0",
            b"verify\0ada\0",
            b"verify\0ada\0password",
            b"verify\0ada\0password\0more\0",
            b"Verify\0ada\0password\0",
            b"verify\0\xff\0password\0",
        ] {
            assert!(Request::parse(bytes).is_none(), "{bytes:?}");
        }
    }

    #[test]
    fn the_longest_request_that_can_succeed_fits() {
        let request = "create".len() + LONGEST_NAME + LONGEST_PASSWORD + 3;
        assert!(request < REQUEST_BYTES);
    }

    #[test]
    fn an_answer_is_one_line_of_known_words() {
        let line = |result| Answer(result).to_string();
        assert_eq!(line(Ok(1000)), "ok 1000");
        assert_eq!(line(Err(Failure::Wrong)), "wrong");
        assert_eq!(line(Err(Refusal::AlreadyExists.into())), "exists");
        assert_eq!(line(Err(Refusal::BadName.into())), "bad-name");
        assert_eq!(line(Err(Refusal::TooMany.into())), "failed");
        assert_eq!(line(Err(Error::NoSpace.into())), "failed");
    }
}
