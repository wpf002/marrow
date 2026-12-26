//! Asks `/bin/authenticate` without waiting for it.

use abi::{Error, RawPollEntry, RawStartRequest, Readiness};
use alloc::string::String;
use alloc::vec::Vec;
use user::files::File;
use user::poll::entry;
use user::process::{Command, Pipe};

const PROGRAM: &str = "/bin/authenticate";
/// No answer is longer.
const LONGEST_ANSWER: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// There is no account yet.
    New,
    /// There are accounts.
    Ready,
    /// The password is right, or the account was made. Holds the number of the user.
    User(u32),
    Wrong,
    Exists,
    BadName,
    BadPassword,
    Busy,
    Failed,
}

/// A question that has been asked.
pub struct Question {
    answers: File,
    line: Vec<u8>,
}

impl Question {
    /// Asks whether there are accounts.
    pub fn state() -> Result<Self, Error> {
        Self::ask(&["state"], &[])
    }

    /// Checks a password, or makes an account if `is_new`.
    pub fn log_in(name: &str, password: &str, is_new: bool) -> Result<Self, Error> {
        let action = if is_new { "create" } else { "verify" };
        Self::ask(&[], &[action, name, password])
    }

    fn ask(arguments: &[&str], input: &[&str]) -> Result<Self, Error> {
        let questions = Pipe::new()?;
        let answers = Pipe::new()?;
        let descriptors = [questions.reader.descriptor(), answers.writer.descriptor()];
        let [reader, writer] = descriptors.map(|descriptor| descriptor as u32);
        Command::new(PROGRAM, "authenticate")
            .arguments(arguments)
            .streams([reader, writer, RawStartRequest::NO_DESCRIPTOR])
            .start()?;
        // A pipe holds far more than two fields of a dialog, so this never waits.
        for text in input {
            questions.writer.write_all(text.as_bytes())?;
            questions.writer.write_all(&[0])?;
        }
        Ok(Self { answers: answers.reader, line: Vec::new() })
    }

    pub fn poll_entry(&self) -> RawPollEntry {
        entry(self.answers.descriptor() as u32, Readiness::READABLE)
    }

    /// Must be called when there is something to read. `None` if the answer isn't complete.
    pub fn read(&mut self) -> Option<Answer> {
        let mut bytes = [0; LONGEST_ANSWER];
        let count = self.answers.read(&mut bytes).unwrap_or(0);
        self.line.extend_from_slice(&bytes[..count]);
        let has_ended = count == 0 || self.line.contains(&b'\n');
        (has_ended || self.line.len() > LONGEST_ANSWER).then(|| parse(&self.line))
    }
}

fn parse(line: &[u8]) -> Answer {
    let text = String::from_utf8_lossy(line);
    match text.trim_end() {
        "new" => Answer::New,
        "ready" => Answer::Ready,
        "wrong" => Answer::Wrong,
        "exists" => Answer::Exists,
        "bad-name" => Answer::BadName,
        "bad-password" => Answer::BadPassword,
        "busy" => Answer::Busy,
        other => {
            let number = other.strip_prefix("ok ").and_then(|number| number.parse().ok());
            number.map_or(Answer::Failed, Answer::User)
        }
    }
}
