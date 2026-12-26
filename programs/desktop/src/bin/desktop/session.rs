//! What a login starts, until all of it has ended.

use abi::{Error, RawStartRequest};
use alloc::format;
use alloc::string::String;
use user::channel::Channel;
use user::filesystem::set_current_directory;
use user::process::{Command, Session as SessionOf, is_running, list};
use windows::{Panel, Title};

const NO_DESCRIPTOR: u32 = RawStartRequest::NO_DESCRIPTOR;

pub struct Session {
    /// `/bin/session`, whose number is also that of the session.
    pub process: u64,
    pub panel: Panel,
    user: u32,
    /// The session ends when this is closed.
    channel: Option<Channel>,
}

impl Session {
    pub fn start(name: &str, user: u32) -> Result<Self, Error> {
        let (ours, theirs) = Channel::pair()?;
        let home = format!("/home/{name}");
        set_current_directory(&home)?;
        let process = Command::new("/bin/session", "session")
            .streams([theirs.descriptor(), NO_DESCRIPTOR, NO_DESCRIPTOR])
            .session(SessionOf::New)
            .user(user)
            .start()?;
        Ok(Self { process, panel: Panel::new(Title::new(name)), user, channel: Some(ours) })
    }

    /// Starts a program with a window. Returns its id and the desktop's end of the channel.
    pub fn open(&self, program: &str) -> Result<(u64, Channel), Error> {
        let (ours, theirs) = Channel::pair()?;
        let path: String = format!("/bin/{program}");
        let process = Command::new(&path, program)
            .streams([theirs.descriptor(), NO_DESCRIPTOR, NO_DESCRIPTOR])
            .session(SessionOf::Of(self.process))
            .user(self.user)
            .start()?;
        Ok((process, ours))
    }

    /// Ends everything that the user has started.
    pub fn end(&mut self) {
        self.channel = None;
    }

    pub fn is_ending(&self) -> bool {
        self.channel.is_none()
    }

    /// Whether no program of the session runs any more.
    pub fn has_ended(&self) -> Result<bool, Error> {
        for entry in list() {
            let entry = entry?;
            if entry.session == self.process && is_running(&entry) {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
