//! The desktop's side of one window: the channel to its program and the pixels that it shows.

use abi::{Error, RawPollEntry, Readiness};
use core::time::Duration;
use desktop::pixels::Pixels;
use graphics::{Canvas, PointerShape, Scale};
use user::channel::Channel;
use user::poll::entry;
use windows::{Broken, Client, Request, ToProgram, WindowId};

/// Messages that are taken from a program in one round, so that none keeps the others waiting.
const MESSAGES_PER_ROUND: usize = 16;

pub struct Connection {
    pub process: u64,
    /// `None` until the program has opened its window.
    pub window: Option<WindowId>,
    pub shape: PointerShape,
    /// When the program was last asked to close, on the clock.
    pub asked_to_close: Option<Duration>,
    channel: Channel,
    client: Client,
    surface: Option<Pixels>,
    /// The size that the program was told.
    told_size: Option<(i32, i32)>,
    told_focus: bool,
    /// The number of the last damage that isn't on the screen yet.
    unanswered: Option<u32>,
    must_ask_to_close: bool,
}

impl Connection {
    pub fn new(process: u64, channel: Channel) -> Self {
        Self {
            process,
            window: None,
            shape: PointerShape::Arrow,
            asked_to_close: None,
            channel,
            client: Client::default(),
            surface: None,
            told_size: None,
            told_focus: false,
            unanswered: None,
            must_ask_to_close: false,
        }
    }

    pub fn canvas(&self) -> Option<Canvas<'_>> {
        self.surface.as_ref().and_then(Pixels::canvas)
    }

    /// Asks for room too if something couldn't be sent.
    pub fn poll_entry(&self, size: Option<(i32, i32)>, has_focus: bool) -> RawPollEntry {
        let owes = self.must_ask_to_close
            || self.next_size(size).is_some()
            || (self.told_size.is_some() && self.told_focus != has_focus);
        let wanted =
            if owes { Readiness::READABLE | Readiness::WRITABLE } else { Readiness::READABLE };
        entry(self.channel.descriptor(), wanted)
    }

    /// Hands the next messages of the program to `take`. Fails if the program is gone or broke a
    /// rule, and its window has to go.
    pub fn receive(
        &mut self,
        mut take: impl FnMut(&mut Self, Request) -> Result<(), Broken>,
    ) -> Result<(), Broken> {
        for _ in 0..MESSAGES_PER_ROUND {
            let received = match self.channel.receive() {
                Ok(received) => received,
                Err(Error::WouldBlock) => break,
                Err(_) => return Err(Broken),
            };
            let request = received.bytes().to_vec();
            let memory = received.attached;
            let size = match &memory {
                Some(memory) => Some(memory.size().map_err(|_| Broken)?),
                None => None,
            };
            let request = self.client.receive(&request, size)?;
            if let (Request::Surface { width, height }, Some(memory)) = (request, memory) {
                // The old one goes first, so that a program can't make the desktop map two.
                self.surface = None;
                let pixels = Pixels::of_program(memory, (width, height)).map_err(|_| Broken)?;
                self.surface = Some(pixels);
            }
            if let Request::Damage { number, .. } = request {
                self.unanswered = Some(number);
            }
            take(self, request)?;
        }
        Ok(())
    }

    /// Returns whether the message was sent. Nobody waits for a program that takes none.
    pub fn send(&self, message: &ToProgram) -> bool {
        self.channel.send(message.encode().as_bytes(), None).is_ok()
    }

    pub fn ask_to_close(&mut self, now: Duration) {
        self.asked_to_close.get_or_insert(now);
        self.must_ask_to_close = true;
    }

    /// The size that the program should be told now. While it still draws for the last one, a new
    /// one waits.
    fn next_size(&self, size: Option<(i32, i32)>) -> Option<(i32, i32)> {
        let has_followed = self.surface.as_ref().map(Pixels::size) == self.told_size;
        size.filter(|_| self.told_size != size && (self.told_size.is_none() || has_followed))
    }

    /// Tells the program what has changed, as far as there is room.
    pub fn update(&mut self, size: Option<(i32, i32)>, scale: Scale, has_focus: bool) {
        if let Some((width, height)) = self.next_size(size) {
            let (columns, rows) = (width.unsigned_abs(), height.unsigned_abs());
            let message =
                ToProgram::Configure { width: columns, height: rows, scale, is_focused: has_focus };
            if self.send(&message) {
                self.told_size = size;
                self.told_focus = has_focus;
            }
        }
        if self.told_size.is_some()
            && self.told_focus != has_focus
            && self.send(&ToProgram::Focus { is_focused: has_focus })
        {
            self.told_focus = has_focus;
        }
        if self.must_ask_to_close && self.send(&ToProgram::CloseRequest) {
            self.must_ask_to_close = false;
        }
    }

    /// Tells the program that its last damage is on the screen. If it takes no messages, it doesn't
    /// wait for this one either.
    pub fn finish_frame(&mut self) {
        if let Some(number) = self.unanswered.take() {
            self.send(&ToProgram::FrameDone { number });
        }
    }

    pub fn end(&self) -> Result<(), Error> {
        match user::process::terminate(self.process) {
            // It has ended by itself.
            Err(Error::NotFound) => Ok(()),
            result => result,
        }
    }
}
