//! The window of a program: its channel to the desktop and the pixels that both share.

use crate::pixels::Pixels;
use abi::{Error, InputKind, RawPollEntry, Readiness};
use core::time::Duration;
use graphics::{Canvas, PointerShape, Rectangle, Scale};
use user::channel::Channel;
use user::poll::{entry, poll};
use user::system::WaitLimit;
use windows::{Title, ToDesktop, ToProgram};

/// What the user did, or the desktop wants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The content has another size, scale or focus. Everything has to be drawn again.
    Changed,
    Key {
        usage: u32,
        modifiers: u32,
        character: u8,
    },
    Pointer {
        x: i32,
        y: i32,
    },
    /// The left button.
    Press {
        x: i32,
        y: i32,
    },
    Wheel {
        steps: i32,
    },
    Close,
}

pub struct Window {
    channel: Channel,
    pixels: Option<Pixels>,
    size: (i32, i32),
    scale: Scale,
    is_focused: bool,
    /// What has to be drawn again.
    damage: Rectangle,
    last_frame: u32,
    /// The desktop hasn't shown the last frame yet.
    is_waiting: bool,
    shape: PointerShape,
}

impl Window {
    /// Opens the window of this program. The sizes are those at scale 1, and the first event tells what
    /// the window got.
    pub fn open(title: &str, size: (i32, i32), minimum: (i32, i32)) -> Result<Self, Error> {
        // The desktop starts each program with it as the first descriptor.
        let channel = Channel::from_descriptor(0);
        let window = Self {
            channel,
            pixels: None,
            size,
            scale: Scale::ONE,
            is_focused: true,
            damage: Rectangle::EMPTY,
            last_frame: 0,
            is_waiting: false,
            shape: PointerShape::Arrow,
        };
        window.send(&ToDesktop::Open {
            title: Title::new(title),
            width: size.0.unsigned_abs(),
            height: size.1.unsigned_abs(),
            minimum_width: minimum.0.unsigned_abs(),
            minimum_height: minimum.1.unsigned_abs(),
        })?;
        Ok(window)
    }

    /// The desktop never lets 32 messages of a program wait, as long as the program waits for its
    /// frames.
    fn send(&self, message: &ToDesktop) -> Result<(), Error> {
        self.channel.send(message.encode().as_bytes(), None)
    }

    pub fn scale(&self) -> Scale {
        self.scale
    }

    pub fn is_focused(&self) -> bool {
        self.is_focused
    }

    pub fn bounds(&self) -> Rectangle {
        Rectangle::new(0, 0, self.size.0, self.size.1)
    }

    pub fn poll_entry(&self) -> RawPollEntry {
        entry(self.channel.descriptor(), Readiness::READABLE)
    }

    /// Waits for the next event, unless the program has something else to do.
    pub fn wait_unless(&self, is_busy: bool) -> Result<(), Error> {
        let limit = if is_busy { WaitLimit::AtMost(Duration::ZERO) } else { WaitLimit::Forever };
        poll(&mut [self.poll_entry()], limit).map(drop)
    }

    /// The next event, or `None` if there is none yet. [`Error::BrokenPipe`] means that the desktop
    /// is gone.
    pub fn next_event(&mut self) -> Result<Option<Event>, Error> {
        loop {
            let received = match self.channel.receive() {
                Ok(received) => received,
                Err(Error::WouldBlock) => return Ok(None),
                Err(error) => return Err(error),
            };
            // Only the desktop has the other end.
            let Some(message) = ToProgram::decode(received.bytes()) else {
                return Err(Error::InvalidArgument);
            };
            if let Some(event) = self.take(message) {
                return Ok(Some(event));
            }
        }
    }

    fn take(&mut self, message: ToProgram) -> Option<Event> {
        match message {
            ToProgram::Configure { width, height, scale, is_focused } => {
                let side = |pixels| i32::try_from(pixels).unwrap_or(1).max(1);
                self.size = (side(width), side(height));
                self.scale = scale;
                self.is_focused = is_focused;
                self.damage_all();
                Some(Event::Changed)
            }
            ToProgram::Focus { is_focused } => {
                self.is_focused = is_focused;
                self.damage_all();
                Some(Event::Changed)
            }
            ToProgram::Key { kind: InputKind::KeyReleased, .. } => None,
            ToProgram::Key { usage, modifiers, character, .. } => {
                Some(Event::Key { usage, modifiers, character })
            }
            ToProgram::Pointer { x, y } => Some(Event::Pointer { x, y }),
            ToProgram::Button { button: abi::buttons::LEFT, is_pressed: true, x, y } => {
                Some(Event::Press { x, y })
            }
            ToProgram::Button { .. } => None,
            ToProgram::Wheel { steps } => Some(Event::Wheel { steps }),
            ToProgram::CloseRequest => Some(Event::Close),
            ToProgram::FrameDone { number } => {
                self.is_waiting &= number != self.last_frame;
                None
            }
        }
    }

    pub fn damage_all(&mut self) {
        self.damage = self.bounds();
    }

    pub fn damage(&mut self, area: Rectangle) {
        self.damage = self.damage.joined(area.intersection(self.bounds()));
    }

    pub fn set_title(&self, title: &str) -> Result<(), Error> {
        self.send(&ToDesktop::Title(Title::new(title)))
    }

    pub fn set_pointer(&mut self, shape: PointerShape) -> Result<(), Error> {
        if shape == self.shape {
            return Ok(());
        }
        self.shape = shape;
        self.send(&ToDesktop::Pointer(shape))
    }

    /// Whether the last frame isn't on the screen yet.
    pub fn is_waiting(&self) -> bool {
        self.is_waiting
    }

    /// Whether [`Self::show`] would draw something now.
    pub fn wants_frame(&self) -> bool {
        !self.damage.is_empty() && !self.is_waiting
    }

    /// Lets `draw` draw the damage, unless the desktop hasn't shown the last frame yet.
    pub fn show(&mut self, draw: impl FnOnce(&Canvas, Scale)) -> Result<(), Error> {
        if !self.wants_frame() {
            return Ok(());
        }
        if self.pixels.as_ref().is_none_or(|pixels| pixels.size() != self.size) {
            // The old pixels are released first, because together they could be too many.
            self.pixels = None;
            let pixels = Pixels::new(self.size)?;
            let (width, height) = (self.size.0.unsigned_abs(), self.size.1.unsigned_abs());
            let message = ToDesktop::Surface { width, height }.encode();
            self.channel.send(message.as_bytes(), Some(pixels.memory()))?;
            self.pixels = Some(pixels);
            self.damage_all();
        }
        let Some(canvas) = self.pixels.as_ref().and_then(Pixels::canvas) else {
            return Ok(());
        };
        draw(&canvas.clipped(self.damage), self.scale);
        self.last_frame = self.last_frame.wrapping_add(1);
        self.send(&ToDesktop::Damage { area: self.damage, number: self.last_frame })?;
        self.is_waiting = true;
        self.damage = Rectangle::EMPTY;
        Ok(())
    }
}
