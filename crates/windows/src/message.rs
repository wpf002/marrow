//! The messages between a program and the desktop. The first byte names the kind, then come the
//! fields in order, with the lowest byte first. A message has exactly the length of its fields.

use crate::title::Title;
use abi::{InputKind, RawInputEvent};
use graphics::{PointerShape, Rectangle, Scale};

/// The longest message that a channel carries.
pub const MESSAGE_BYTES: usize = 128;

/// What a program tells the desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToDesktop {
    /// Must come first. The sizes are in pixels at scale 1. The desktop answers with
    /// [`ToProgram::Configure`].
    Open {
        title: Title,
        width: u32,
        height: u32,
        minimum_width: u32,
        minimum_height: u32,
    },
    /// The attached shared memory holds the pixels of the window from now on, row by row without
    /// gaps. The desktop shows none of them before it is told of damage.
    Surface {
        width: u32,
        height: u32,
    },
    /// The pixels in `area` have changed. The desktop answers with [`ToProgram::FrameDone`] and
    /// `number` when they are on the screen.
    Damage {
        area: Rectangle,
        number: u32,
    },
    Title(Title),
    /// How the pointer looks over the window.
    Pointer(PointerShape),
}

/// What the desktop tells a program. Positions count from the top left corner of the content, and can
/// lie outside while a button is held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToProgram {
    /// The size that the content has now. A program sends a new [`ToDesktop::Surface`] for it.
    Configure {
        width: u32,
        height: u32,
        scale: Scale,
        is_focused: bool,
    },
    Key {
        kind: InputKind,
        usage: u32,
        modifiers: u32,
        character: u8,
    },
    Pointer {
        x: i32,
        y: i32,
    },
    /// A button from [`abi::buttons`].
    Button {
        button: u32,
        is_pressed: bool,
        x: i32,
        y: i32,
    },
    /// Steps towards the user.
    Wheel {
        steps: i32,
    },
    Focus {
        is_focused: bool,
    },
    /// The user wants the window closed. The program should end.
    CloseRequest,
    FrameDone {
        number: u32,
    },
}

/// The bytes of a message.
#[derive(Clone, Copy)]
pub struct Packet {
    bytes: [u8; MESSAGE_BYTES],
    length: usize,
}

impl Packet {
    fn new(kind: u8) -> Self {
        let mut packet = Self { bytes: [0; MESSAGE_BYTES], length: 0 };
        packet.append(&[kind]);
        packet
    }

    /// Only used with fields that fit.
    fn append(&mut self, field: &[u8]) {
        self.bytes[self.length..self.length + field.len()].copy_from_slice(field);
        self.length += field.len();
    }

    fn number(mut self, number: u32) -> Self {
        self.append(&number.to_le_bytes());
        self
    }

    fn signed(self, number: i32) -> Self {
        self.number(number as u32)
    }

    fn byte(mut self, byte: u8) -> Self {
        self.append(&[byte]);
        self
    }

    fn text(mut self, title: &Title) -> Self {
        self.append(title.as_str().as_bytes());
        self
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
}

/// Takes fields from the front of a message.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn byte(&mut self) -> Option<u8> {
        let (&first, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(first)
    }

    fn number(&mut self) -> Option<u32> {
        let (first, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(u32::from_le_bytes(*first))
    }

    fn signed(&mut self) -> Option<i32> {
        self.number().map(|number| number as i32)
    }

    fn flag(&mut self) -> Option<bool> {
        match self.byte()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    fn title(&mut self) -> Option<Title> {
        Title::from_bytes(core::mem::take(&mut self.0))
    }

    /// `message` if nothing is left.
    fn end<T>(self, message: T) -> Option<T> {
        self.0.is_empty().then_some(message)
    }
}

const SHAPES: [PointerShape; 5] = [
    PointerShape::Arrow,
    PointerShape::Text,
    PointerShape::ResizeAcross,
    PointerShape::ResizeDown,
    PointerShape::ResizeDiagonal,
];

impl ToDesktop {
    pub fn encode(&self) -> Packet {
        match self {
            Self::Open { title, width, height, minimum_width, minimum_height } => Packet::new(1)
                .number(*width)
                .number(*height)
                .number(*minimum_width)
                .number(*minimum_height)
                .text(title),
            Self::Surface { width, height } => Packet::new(2).number(*width).number(*height),
            Self::Damage { area, number } => Packet::new(3)
                .signed(area.x())
                .signed(area.y())
                .signed(area.width())
                .signed(area.height())
                .number(*number),
            Self::Title(title) => Packet::new(4).text(title),
            Self::Pointer(shape) => {
                let index = SHAPES.iter().position(|one| one == shape).unwrap_or_default();
                Packet::new(5).byte(index as u8)
            }
        }
    }

    /// `None` if the bytes are no message.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut fields = Fields(bytes);
        let message = match fields.byte()? {
            1 => Self::Open {
                width: fields.number()?,
                height: fields.number()?,
                minimum_width: fields.number()?,
                minimum_height: fields.number()?,
                title: fields.title()?,
            },
            2 => Self::Surface { width: fields.number()?, height: fields.number()? },
            3 => {
                let [x, y] = [fields.signed()?, fields.signed()?];
                let [width, height] = [fields.signed()?, fields.signed()?];
                let area = Rectangle::new(x, y, width, height);
                if (area.width(), area.height()) != (width, height) {
                    return None;
                }
                Self::Damage { area, number: fields.number()? }
            }
            4 => Self::Title(fields.title()?),
            5 => Self::Pointer(*SHAPES.get(usize::from(fields.byte()?))?),
            _ => return None,
        };
        fields.end(message)
    }
}

impl ToProgram {
    /// The message for a key event, or `None` if it is about something else.
    pub fn key(event: &RawInputEvent) -> Option<Self> {
        let kind = key_kind(event.kind)?;
        let character = u8::try_from(event.character).unwrap_or_default();
        Some(Self::Key { kind, usage: event.code, modifiers: event.modifiers, character })
    }

    pub fn encode(&self) -> Packet {
        match *self {
            Self::Configure { width, height, scale, is_focused } => Packet::new(1)
                .number(width)
                .number(height)
                .byte(scale.number())
                .byte(is_focused.into()),
            Self::Key { kind, usage, modifiers, character } => {
                Packet::new(2).number(kind as u32).number(usage).number(modifiers).byte(character)
            }
            Self::Pointer { x, y } => Packet::new(3).signed(x).signed(y),
            Self::Button { button, is_pressed, x, y } => {
                Packet::new(4).number(button).byte(is_pressed.into()).signed(x).signed(y)
            }
            Self::Wheel { steps } => Packet::new(5).signed(steps),
            Self::Focus { is_focused } => Packet::new(6).byte(is_focused.into()),
            Self::CloseRequest => Packet::new(7),
            Self::FrameDone { number } => Packet::new(8).number(number),
        }
    }

    /// `None` if the bytes are no message.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut fields = Fields(bytes);
        let message = match fields.byte()? {
            1 => Self::Configure {
                width: fields.number()?,
                height: fields.number()?,
                scale: Scale::from_number(fields.byte()?)?,
                is_focused: fields.flag()?,
            },
            2 => Self::Key {
                kind: key_kind(fields.number()?)?,
                usage: fields.number()?,
                modifiers: fields.number()?,
                character: fields.byte()?,
            },
            3 => Self::Pointer { x: fields.signed()?, y: fields.signed()? },
            4 => Self::Button {
                button: fields.number()?,
                is_pressed: fields.flag()?,
                x: fields.signed()?,
                y: fields.signed()?,
            },
            5 => Self::Wheel { steps: fields.signed()? },
            6 => Self::Focus { is_focused: fields.flag()? },
            7 => Self::CloseRequest,
            8 => Self::FrameDone { number: fields.number()? },
            _ => return None,
        };
        fields.end(message)
    }
}

fn key_kind(number: u32) -> Option<InputKind> {
    match InputKind::from_number(number)? {
        kind @ (InputKind::KeyPressed | InputKind::KeyRepeated | InputKind::KeyReleased) => {
            Some(kind)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use random::Random;

    fn to_desktop() -> Vec<ToDesktop> {
        let title = Title::new(&"t".repeat(crate::TITLE_BYTES));
        let mut messages = vec![
            ToDesktop::Open { title, width: 1, height: 2, minimum_width: 3, minimum_height: 4 },
            ToDesktop::Surface { width: u32::MAX, height: 7 },
            ToDesktop::Damage { area: Rectangle::new(-1, 2, 3, 4), number: 5 },
            ToDesktop::Title(Title::new("Files")),
        ];
        messages.extend(SHAPES.map(ToDesktop::Pointer));
        messages
    }

    fn to_program() -> Vec<ToProgram> {
        vec![
            ToProgram::Configure { width: 1, height: 2, scale: Scale::ONE, is_focused: true },
            ToProgram::Key { kind: InputKind::KeyReleased, usage: 4, modifiers: 5, character: 6 },
            ToProgram::Pointer { x: -1, y: i32::MAX },
            ToProgram::Button { button: 1, is_pressed: true, x: 3, y: -4 },
            ToProgram::Wheel { steps: -2 },
            ToProgram::Focus { is_focused: false },
            ToProgram::CloseRequest,
            ToProgram::FrameDone { number: 9 },
        ]
    }

    #[test]
    fn messages_come_back_and_no_other_length_does() {
        for message in to_desktop() {
            let packet = message.encode();
            assert_eq!(ToDesktop::decode(packet.as_bytes()), Some(message));
            let mut longer = packet.as_bytes().to_vec();
            longer.push(0);
            assert_eq!(ToDesktop::decode(&longer), None, "{message:?}");
        }
        for message in to_program() {
            let packet = message.encode();
            let bytes = packet.as_bytes();
            assert_eq!(ToProgram::decode(bytes), Some(message));
            assert_eq!(ToProgram::decode(&bytes[..bytes.len() - 1]), None, "{message:?}");
            assert_eq!(ToProgram::decode(&[bytes, &[0]].concat()), None, "{message:?}");
        }
    }

    #[test]
    fn random_bytes_never_panic_and_mean_what_they_encode_to() {
        let mut random = Random::new(11);
        let mut accepted = [0, 0];
        for _ in 0..300_000 {
            let length = random.below(MESSAGE_BYTES as u64 + 1) as usize;
            let length = if random.below(2) == 0 { length } else { length % 24 };
            let mut bytes: Vec<u8> = (0..length).map(|_| random.next_number() as u8).collect();
            if let Some(first) = bytes.first_mut() {
                *first %= 10;
            }
            if let Some(message) = ToDesktop::decode(&bytes) {
                assert_eq!(message.encode().as_bytes(), bytes);
                accepted[0] += 1;
            }
            if let Some(message) = ToProgram::decode(&bytes) {
                assert_eq!(message.encode().as_bytes(), bytes);
                accepted[1] += 1;
            }
        }
        assert!(accepted.iter().all(|&count| count > 100), "{accepted:?}");
    }
}
