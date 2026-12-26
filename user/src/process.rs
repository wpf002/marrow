//! Starts other programs and waits for them.

use crate::files::File;
use crate::filesystem::{current_directory, resolve};
use crate::{arguments, system};
use abi::{Error, ProcessState, RawProcessEntry, RawStartRequest, SAME_USER, StartFlags};

pub use crate::system::{WaitLimit, terminate, wait, wait_any};

/// Which session a program starts in. Only the system can choose another one than its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Session {
    Same,
    New,
    /// That of a running process which was the first of its session, by its id.
    Of(u64),
}

/// Which group a program starts in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Same,
    New,
    /// That of a child, by its id.
    Of(u64),
}

/// A program that can be started.
#[derive(Clone, Copy)]
pub struct Command<'a> {
    path: &'a str,
    name: &'a str,
    arguments: &'a [&'a str],
    descriptors: [u32; 3],
    group: Group,
    is_foreground: bool,
    session: Session,
    user: u32,
    has_own_terminal: bool,
}

impl<'a> Command<'a> {
    /// The program gets the standard streams of this one unless [`Self::streams`] says otherwise.
    pub fn new(path: &'a str, name: &'a str) -> Self {
        Self {
            path,
            name,
            arguments: &[],
            descriptors: [0, 1, 2],
            group: Group::Same,
            is_foreground: false,
            session: Session::Same,
            user: SAME_USER,
            has_own_terminal: false,
        }
    }

    pub fn arguments(mut self, arguments: &'a [&'a str]) -> Self {
        self.arguments = arguments;
        self
    }

    /// The descriptors of this program that the other one gets as input, output and error.
    pub fn streams(mut self, descriptors: [u32; 3]) -> Self {
        self.descriptors = descriptors;
        self
    }

    pub fn group(mut self, group: Group) -> Self {
        self.group = group;
        self
    }

    /// Lets Ctrl+C end the group of the program, and lets it read from the terminal.
    pub fn in_foreground(mut self, is_foreground: bool) -> Self {
        self.is_foreground = is_foreground;
        self
    }

    pub fn session(mut self, session: Session) -> Self {
        self.session = session;
        self
    }

    /// Runs the program as another user, which only the system can do.
    pub fn user(mut self, user: u32) -> Self {
        self.user = user;
        self
    }

    /// Makes the terminal at the input of the program its own. It must start in [`Group::New`].
    pub fn own_terminal(mut self, has_own_terminal: bool) -> Self {
        self.has_own_terminal = has_own_terminal;
        self
    }

    /// Returns the process id. The program starts in the current directory of this one.
    pub fn start(&self) -> Result<u64, Error> {
        let path = resolve(self.path)?;
        let block =
            arguments::encode(&current_directory(), self.name, self.arguments.iter().copied())?;
        let flags = [
            (self.is_foreground, StartFlags::FOREGROUND),
            (self.has_own_terminal, StartFlags::OWN_TERMINAL),
        ]
        .into_iter()
        .filter(|(is_set, _)| *is_set)
        .fold(StartFlags::NONE, |all, (_, flag)| all.with(flag));
        let request = RawStartRequest {
            path: path.as_ptr() as u64,
            path_length: path.len() as u64,
            arguments: block.as_ptr() as u64,
            arguments_length: block.len() as u64,
            descriptors: self.descriptors,
            flags: flags.bits(),
            group: match self.group {
                Group::Same => RawStartRequest::SAME_GROUP,
                Group::New => RawStartRequest::NEW_GROUP,
                Group::Of(process) => process,
            },
            session: match self.session {
                Session::Same => RawStartRequest::SAME_SESSION,
                Session::New => RawStartRequest::NEW_SESSION,
                Session::Of(process) => process,
            },
            user: self.user,
            reserved: 0,
        };
        // SAFETY: `path` and `block` live until the call has returned.
        unsafe { system::start(&request) }
    }
}

/// The two ends of a new pipe. Each is closed when it is dropped.
pub struct Pipe {
    pub reader: File,
    pub writer: File,
}

impl Pipe {
    pub fn new() -> Result<Self, Error> {
        let ends = system::pipe()?;
        Ok(Self {
            reader: File::from_descriptor(ends.reader),
            writer: File::from_descriptor(ends.writer),
        })
    }
}

/// All processes, by their ids.
pub fn list() -> impl Iterator<Item = Result<RawProcessEntry, Error>> {
    let mut last = Some(0);
    core::iter::from_fn(move || {
        let entry = system::next_process(last?).transpose()?;
        // An error would come again and again.
        last = entry.as_ref().ok().map(|entry| entry.id);
        Some(entry)
    })
}

pub fn is_running(entry: &RawProcessEntry) -> bool {
    ProcessState::from_number(entry.state) == Some(ProcessState::Running)
}
