//! Types at the shell of a guest over the serial port, and compares everything it answers.
//!
//! What programs write can look like a line of the kernel, so no such line counts as a sign that a
//! case has passed. A session passes only if the text since the start of `init` is byte for byte what
//! the case expects. The harness still fails a case for every failure line in the log, whoever wrote
//! it, so a program can make a case fail this way but never pass.

use std::io::Write;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use crate::guest::{Guest, Progress};

/// The last line of the kernel before programs write to the terminal.
pub const INIT_LINE: &str = "[info] process 1 runs /bin/init from the root filesystem";
pub const FIRST_PROMPT: &str = "/$ ";
const PROMPT_END: &str = "$ ";
const CONTINUATION_PROMPT: &str = "> ";
/// A longer line scrolls while it is typed, so more than its characters is shown.
const ROW_COLUMNS: usize = 80;
/// Stands for a process id in a transcript. In a line that is typed it is the last one shown.
const ID: &str = "<id>";
/// How much of the output a message shows if only its end matters.
const REPORTED_CHARACTERS: usize = 500;
/// Lets the rest of wrong output arrive, so that the message shows it.
const DIFFERENCE_GRACE: Duration = Duration::from_millis(500);

pub struct Session {
    input: UnixStream,
    /// How much of the serial log has been compared.
    position: usize,
    last_id: String,
}

/// How far the output is what it should be.
#[derive(Debug, PartialEq, Eq)]
enum Match {
    /// All of it, with the last process id in it.
    Whole(Option<String>),
    /// Nothing is wrong yet, but the end is missing.
    Start,
    Different,
}

/// A line to type, and what is shown from there to the next prompt with that prompt.
#[derive(Debug, PartialEq, Eq)]
struct Step {
    line: String,
    expected: String,
}

impl Session {
    /// Waits for the first prompt of a shell that `init` has started.
    pub fn start(guest: &mut Guest) -> Result<Self, String> {
        let mut session = Self::start_at_init(guest)?;
        session.expect(guest, &format!("\n{FIRST_PROMPT}"))?;
        Ok(session)
    }

    /// Begins with whatever programs show first.
    pub fn start_at_init(guest: &mut Guest) -> Result<Self, String> {
        guest.wait_for_line(INIT_LINE)?;
        let mut position = 0;
        guest.wait_for_output(|raw| {
            // The line has been seen, so it is there.
            position = end_of(raw, INIT_LINE.as_bytes()).unwrap_or(0);
            Progress::Done
        })?;
        let input = guest.connect_serial()?;
        Ok(Self { input, position, last_id: String::new() })
    }

    /// Waits for the first prompt and for a line of the kernel, which can come before or after it.
    pub fn start_beside_log(guest: &mut Guest, line: &str) -> Result<Self, String> {
        guest.wait_for_line(line)?;
        let prompt = format!("\n{FIRST_PROMPT}");
        let mut position = 0;
        guest.wait_for_output(|raw| {
            position = raw.len();
            let is_there = without_carriage_returns(raw).contains(&prompt);
            if is_there { Progress::Done } else { Progress::Running }
        })?;
        let mut session = Self { input: guest.connect_serial()?, position, last_id: String::new() };
        // The line can be behind the prompt. After an empty line there is a prompt at the end again.
        session.send(b"\r")?;
        session.expect_end(guest, &prompt).map(|_| session)
    }

    /// Types a command and waits for the next prompt. Returns the output, which must have each of the
    /// parts. The kernel's own lines can be in between.
    pub fn command(
        &mut self,
        guest: &mut Guest,
        line: &str,
        parts: &[&str],
    ) -> Result<String, String> {
        self.type_line(line)?;
        self.finish_command(guest, line, parts)
    }

    /// Types a line without waiting for anything.
    pub fn type_line(&mut self, line: &str) -> Result<(), String> {
        self.send(format!("{line}\r").as_bytes())
    }

    /// The second half of [`Self::command`], for a line that has been typed.
    pub fn finish_command(
        &mut self,
        guest: &mut Guest,
        line: &str,
        parts: &[&str],
    ) -> Result<String, String> {
        let start = self.position;
        let end = format!("\n{FIRST_PROMPT}");
        let mut output = String::new();
        let result = guest.wait_for_output(|raw| {
            let new = raw.get(start..).unwrap_or(&[]);
            self.position = start + new.len();
            output = without_carriage_returns(new);
            // The kernel can log something behind the prompt.
            let answer = output.split_once(line).map(|(_, answer)| answer);
            if answer.is_some_and(|answer| answer.contains(&end)) {
                Progress::Done
            } else {
                Progress::Running
            }
        });
        let missing = parts.iter().find(|part| !output.contains(**part));
        match (result, missing) {
            (Ok(()), None) => Ok(output),
            (Ok(()), Some(part)) => {
                Err(format!("after {line:?}: no {part:?} in\n{}", quote(&output)))
            }
            (Err(error), _) => Err(format!("after {line:?}: {error}\n{}", quote(&output))),
        }
    }

    /// Types each line of the transcript that follows a prompt. The output must be exactly the
    /// transcript. Its last line is a prompt without the space at its end.
    pub fn play(&mut self, guest: &mut Guest, transcript: &str) -> Result<(), String> {
        for step in steps(transcript)? {
            let line = step.line.replace(ID, &self.last_id);
            // The output starts with the line as it was typed.
            let typed_ids = step.line.matches(ID).count();
            let expected = step.expected.replacen(ID, &self.last_id, typed_ids);
            let result = self.type_line(&line).and_then(|()| self.expect(guest, &expected));
            result.map_err(|error| format!("after {line:?}: {error}"))?;
        }
        Ok(())
    }

    /// Types bytes as they are, such as control characters.
    pub fn send(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.input.write_all(bytes).map_err(|error| format!("cannot type: {error}"))
    }

    /// Waits for any output, such as the answer to a key that moves the cursor.
    pub fn wait_for_change(&mut self, guest: &mut Guest) -> Result<(), String> {
        let start = self.position;
        guest.wait_for_output(|raw| {
            self.position = raw.len().max(start);
            if raw.len() > start { Progress::Done } else { Progress::Running }
        })
    }

    /// Waits until the output since the last call ends with `end`, and returns it. For output that
    /// no transcript can give, like that of a line that is edited.
    pub fn expect_end(&mut self, guest: &mut Guest, end: &str) -> Result<String, String> {
        let start = self.position;
        let mut actual = String::new();
        let result = guest.wait_for_output(|raw| {
            let new = raw.get(start..).unwrap_or(&[]);
            self.position = start + new.len();
            actual = without_carriage_returns(new);
            if actual.ends_with(end) { Progress::Done } else { Progress::Running }
        });
        match result {
            Ok(()) => Ok(actual),
            Err(error) => {
                let last = actual.char_indices().rev().nth(REPORTED_CHARACTERS);
                let last = &actual[last.map_or(0, |(index, _)| index)..];
                Err(format!("{error}\nexpected end:\n{}\nactual:\n{}", quote(end), quote(last)))
            }
        }
    }

    /// Waits until the output since the last call is `expected`.
    pub fn expect(&mut self, guest: &mut Guest, expected: &str) -> Result<(), String> {
        let start = self.position;
        let mut actual = String::new();
        let mut last_id = None;
        let mut different_since = None;
        let result = guest.wait_for_output(|raw| {
            let new = raw.get(start..).unwrap_or(&[]);
            self.position = start + new.len();
            actual = without_carriage_returns(new);
            match compare(expected, &actual) {
                Match::Whole(id) => {
                    last_id = id;
                    Progress::Done
                }
                Match::Start => Progress::Running,
                Match::Different => {
                    let since: &mut Instant = different_since.get_or_insert_with(Instant::now);
                    if since.elapsed() < DIFFERENCE_GRACE {
                        Progress::Running
                    } else {
                        Progress::Failed("other output".to_owned())
                    }
                }
            }
        });
        if let Some(id) = last_id {
            self.last_id = id;
        }
        result.map_err(|error| {
            format!("{error}\nexpected:\n{}\nactual:\n{}", quote(expected), quote(&actual))
        })
    }
}

/// The position after the first occurrence.
fn end_of(text: &[u8], part: &[u8]) -> Option<usize> {
    text.windows(part.len()).position(|window| window == part).map(|start| start + part.len())
}

/// Turns the line ends of a serial terminal into line feeds. A carriage return alone stays.
fn without_carriage_returns(raw: &[u8]) -> String {
    String::from_utf8_lossy(raw).replace("\r\n", "\n")
}

/// Shows spaces at the end of lines and control characters.
fn quote(text: &str) -> String {
    let lines: Vec<String> = text.split('\n').map(|line| format!("  | {line:?}")).collect();
    lines.join("\n")
}

/// Compares the output with a text in which [`ID`] stands for any number.
fn compare(expected: &str, actual: &str) -> Match {
    // The end of a line can be on its way.
    let mut rest = actual.strip_suffix('\r').unwrap_or(actual);
    let mut id = None;
    let mut parts = expected.split(ID).peekable();
    while let Some(part) = parts.next() {
        if rest.len() < part.len() && part.starts_with(rest) {
            return Match::Start;
        }
        let Some(after) = rest.strip_prefix(part) else {
            return Match::Different;
        };
        rest = after;
        if parts.peek().is_some() {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            if digits == rest.len() {
                return Match::Start;
            }
            if digits == 0 {
                return Match::Different;
            }
            id = Some(rest[..digits].to_owned());
            rest = &rest[digits..];
        }
    }
    if rest.is_empty() { Match::Whole(id) } else { Match::Different }
}

/// The length of the prompt at the start of a line. The shell shows a directory, which in a transcript
/// has no space in its path.
fn prompt_length(line: &str) -> Option<usize> {
    if line.starts_with(CONTINUATION_PROMPT) {
        return Some(CONTINUATION_PROMPT.len());
    }
    let end =
        line.find(PROMPT_END).filter(|&end| line.starts_with('/') && !line[..end].contains(' '))?;
    Some(end + PROMPT_END.len())
}

fn steps(transcript: &str) -> Result<Vec<Step>, String> {
    let (lines, last) = transcript
        .trim_end_matches('\n')
        .rsplit_once('\n')
        .filter(|(_, last)| last.starts_with('/') && last.ends_with('$'))
        .ok_or("the transcript doesn't end with a prompt")?;
    let mut steps: Vec<Step> = Vec::new();
    for line in lines.split('\n').chain([format!("{last} ").as_str()]) {
        let length = prompt_length(line);
        match (length, steps.last_mut()) {
            (None, None) => return Err(format!("the transcript starts with {line:?}")),
            (None, Some(step)) => step.expected += &format!("{line}\n"),
            (Some(length), step) => {
                if line.len() >= ROW_COLUMNS {
                    return Err(format!("the row of the terminal would scroll with {line:?}"));
                }
                let (prompt, typed) = line.split_at(length);
                if let Some(step) = step {
                    step.expected += prompt;
                }
                steps.push(Step { line: typed.to_owned(), expected: format!("{typed}\n") });
            }
        }
    }
    // The last prompt is only waited for.
    steps.pop();
    Ok(steps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_transcript_is_typed_up_to_its_last_prompt() {
        let step = |line: &str, expected: &str| Step {
            line: line.to_owned(),
            expected: expected.to_owned(),
        };
        let found = steps("/$ cd /a\n/a$ cat |\n> wc\nx $ y\n\n/a$\n").unwrap();
        assert_eq!(
            found,
            [
                step("cd /a", "cd /a\n/a$ "),
                step("cat |", "cat |\n> "),
                step("wc", "wc\nx $ y\n\n/a$ ")
            ]
        );
        assert!(steps("a\n/$").is_err());
        assert!(steps("/$ a\nb").is_err());
        assert!(steps(&format!("/$ {}\n/$", "a".repeat(76))).is_ok());
        assert!(steps(&format!("/$ {}\n/$", "a".repeat(77))).is_err());
    }

    #[test]
    fn output_is_compared_to_its_last_byte() {
        assert_eq!(compare("a\n/$ ", "a\n/$ "), Match::Whole(None));
        assert_eq!(compare("a\n/$ ", "a\n/$"), Match::Start);
        assert_eq!(compare("a\n/$ ", "a\r"), Match::Start);
        assert_eq!(compare("a\n/$ ", ""), Match::Start);
        for actual in ["a\n/$ x", "b", "a\n\n", "a\n[error] x\n/$ "] {
            assert_eq!(compare("a\n/$ ", actual), Match::Different, "{actual:?}");
        }
    }

    #[test]
    fn process_ids_can_be_any_number() {
        assert_eq!(compare("<id>\n$ ", "123\n$ "), Match::Whole(Some("123".to_owned())));
        assert_eq!(compare("<id> <id>\n", "4 56\n"), Match::Whole(Some("56".to_owned())));
        assert_eq!(compare("<id>\n$ ", "12"), Match::Start);
        assert_eq!(compare("<id>\n$ ", "x\n$ "), Match::Different);
        assert_eq!(compare("<id>\n$ ", "1x\n$ "), Match::Different);
    }

    #[test]
    fn only_the_ends_of_lines_lose_their_carriage_return() {
        assert_eq!(without_carriage_returns(b"a\r\nb\rc\r"), "a\nb\rc\r");
    }
}
