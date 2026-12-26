//! Where the lines of a shell come from.

use abi::{Error, FileKind, limits::LINE_BYTES};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use user::error_line;
use user::filesystem::{current_directory, open_to_read};
use user::input::Input;
use user::streams::{Stream, standard, write_error};
use user::system;

/// The descriptor of the standard input.
const INPUT: u32 = Stream::Input as u32;

/// What a line can't be read for.
pub enum ReadError {
    /// The user pressed Ctrl+C.
    Interrupted,
    Failed(Error),
    NotText,
}

pub enum Source<'a> {
    Terminal,
    /// The standard input, if it is no terminal.
    Stream,
    Script(Input),
    /// The lines that are left.
    Text(&'a str),
}

impl Source<'_> {
    pub fn standard_input() -> Self {
        let status = standard(Stream::Input).and_then(|input| input.status().ok());
        match status {
            Some(status) if status.kind == FileKind::Terminal => Self::Terminal,
            _ => Self::Stream,
        }
    }

    pub fn script(path: &str) -> Result<Self, Error> {
        open_to_read(path).map(|file| Self::Script(Input::from_file(file)))
    }

    /// The next line without its line feed, or `None` at the end. At a terminal it is asked for with a
    /// prompt first, which is another one if the line continues a command.
    pub fn next_line(&mut self, is_continuation: bool) -> Result<Option<String>, ReadError> {
        let mut line = Vec::new();
        let has_line = match self {
            Self::Terminal => read_from_terminal(&mut line, is_continuation)?,
            Self::Stream => read_from_stream(&mut line).map_err(ReadError::Failed)?,
            Self::Script(input) => input.read_line(&mut line).map_err(ReadError::Failed)?,
            Self::Text("") => false,
            Self::Text(text) => {
                let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
                line.extend_from_slice(first.as_bytes());
                *text = rest;
                true
            }
        };
        if line.last() == Some(&b'\n') {
            line.pop();
        }
        if !has_line {
            return Ok(None);
        }
        String::from_utf8(line).map(Some).map_err(|_| ReadError::NotText)
    }
}

fn read_from_terminal(line: &mut Vec<u8>, is_continuation: bool) -> Result<bool, ReadError> {
    // Without a place for the prompt, the shell still works.
    let _ = if is_continuation {
        write_error(format_args!("> "))
    } else {
        write_error(format_args!("{}$ ", current_directory()))
    };
    *line = vec![0; LINE_BYTES + 1];
    let count = system::read_line(INPUT, line).map_err(|error| match error {
        Error::Interrupted => ReadError::Interrupted,
        error => ReadError::Failed(error),
    })?;
    line.truncate(count);
    if count == 0 {
        // Whatever is shown next belongs on a line of its own.
        error_line!("");
    }
    Ok(count > 0)
}

/// Reads byte by byte, because what follows the line belongs to the command in it.
fn read_from_stream(line: &mut Vec<u8>) -> Result<bool, Error> {
    let input = standard(Stream::Input).ok_or(Error::BadDescriptor)?;
    let mut byte = [0];
    while input.read(&mut byte)? > 0 {
        line.try_reserve(1).map_err(|_| Error::OutOfMemory)?;
        line.push(byte[0]);
        if byte == *b"\n" {
            break;
        }
    }
    Ok(!line.is_empty())
}
