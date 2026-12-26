//! Connects the commands of a pipeline and starts them.

use abi::{Error, FileKind, OpenFlags};
use alloc::string::String;
use alloc::vec::Vec;
use user::files::File;
use user::filesystem::open;
use user::message::describe;
use user::process::{Command, Group, Pipe};
use user::streams::{Stream, standard};

use crate::grammar::Operator;

const STREAMS: [Stream; 3] = [Stream::Input, Stream::Output, Stream::Error];
const COMMAND_DIRECTORY: &str = "/bin/";

pub const NOT_STARTED: u8 = 126;
pub const NOT_FOUND: u8 = 127;

/// A command whose parameters have been replaced.
pub struct Prepared {
    pub words: Vec<String>,
    pub redirections: Vec<Redirection>,
}

impl Prepared {
    /// Empty if there are no words.
    pub fn name(&self) -> &str {
        self.words.first().map_or("", String::as_str)
    }
}

pub enum Redirection {
    File(Operator, String),
    ErrorToOutput,
}

/// The descriptors that a command gets, and those of the shell that only it needs. They are closed
/// when this is dropped.
pub struct Connections {
    descriptors: [u32; 3],
    files: Vec<File>,
}

/// A file that can't be opened.
pub struct OpenError<'a> {
    pub path: &'a str,
    pub error: Error,
}

/// Which part of the pipeline a command is.
#[derive(Clone, Copy)]
pub struct Position {
    pub is_last: bool,
    pub is_background: bool,
}

impl Connections {
    /// Goes from the left to the right. `previous` is the pipe from the command before, and becomes
    /// that to the one after.
    pub fn new(previous: &mut Option<File>, position: Position) -> Result<Self, Error> {
        let mut connections =
            Self { descriptors: STREAMS.map(|stream| stream as u32), files: Vec::new() };
        let input = match previous.take() {
            Some(reader) => Some(reader),
            // Nobody can write to this pipe, so reading gives the end at once.
            None if position.is_background => Some(Pipe::new()?.reader),
            None => None,
        };
        if let Some(input) = input {
            connections.connect(Stream::Input, input);
        }
        if !position.is_last {
            let pipe = Pipe::new()?;
            connections.connect(Stream::Output, pipe.writer);
            *previous = Some(pipe.reader);
        }
        Ok(connections)
    }

    pub fn redirect<'a>(&mut self, redirections: &'a [Redirection]) -> Result<(), OpenError<'a>> {
        for redirection in redirections {
            match redirection {
                Redirection::ErrorToOutput => {
                    self.descriptors[Stream::Error as usize] =
                        self.descriptors[Stream::Output as usize];
                }
                Redirection::File(operator, path) => {
                    let (stream, flags) = target(*operator);
                    let file = open(path, flags)
                        .and_then(|file| match file.status()?.kind {
                            FileKind::Directory => Err(Error::IsDirectory),
                            FileKind::File | FileKind::Terminal | FileKind::Pipe => Ok(file),
                        })
                        .map_err(|error| OpenError { path, error })?;
                    self.connect(stream, file);
                }
            }
        }
        Ok(())
    }

    fn connect(&mut self, stream: Stream, file: File) {
        self.descriptors[stream as usize] = file.descriptor() as u32;
        self.files.push(file);
    }

    /// Whether the command can read or write at the terminal.
    fn has_terminal(&self) -> bool {
        STREAMS.into_iter().any(|stream| {
            self.descriptors.contains(&(stream as u32))
                && standard(stream)
                    .and_then(|stream| stream.status().ok())
                    .is_some_and(|status| status.kind == FileKind::Terminal)
        })
    }
}

fn target(operator: Operator) -> (Stream, OpenFlags) {
    let write = OpenFlags::WRITE | OpenFlags::CREATE;
    match operator {
        Operator::Output => (Stream::Output, write | OpenFlags::TRUNCATE),
        Operator::Append => (Stream::Output, write | OpenFlags::APPEND),
        Operator::ErrorOutput => (Stream::Error, write | OpenFlags::TRUNCATE),
        Operator::ErrorAppend => (Stream::Error, write | OpenFlags::APPEND),
        // The parser gives a file to no other operator.
        _ => (Stream::Input, OpenFlags::READ),
    }
}

/// How the shell shows that a command can't be started.
pub struct StartError {
    pub reason: &'static str,
    pub status: u8,
}

/// Starts a program and returns its process id.
pub fn start(
    words: &[String],
    connections: &Connections,
    group: Group,
    is_foreground: bool,
) -> Result<u64, StartError> {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let (name, arguments) = words.split_first().unwrap_or((&"", &[]));
    let is_path = name.contains('/');
    let unknown = StartError { reason: "command not found", status: NOT_FOUND };
    if ["", ".", ".."].contains(name) {
        return Err(unknown);
    }
    let path = if is_path { String::from(*name) } else { [COMMAND_DIRECTORY, name].concat() };
    Command::new(&path, name)
        .arguments(arguments)
        .streams(connections.descriptors)
        .group(group)
        // Without a terminal there is none to have in the foreground.
        .in_foreground(is_foreground && connections.has_terminal())
        .start()
        .map_err(|error| match error {
            Error::NotFound if !is_path => unknown,
            Error::NotFound => StartError { reason: describe(error), status: NOT_FOUND },
            error => StartError { reason: describe(error), status: NOT_STARTED },
        })
}
