//! What the calls for the screen, input, channels, shared memory and terminals take and give.

use core::ops::BitOr;

/// Something that [`RawPollEntry::wanted`] asks for or [`RawPollEntry::ready`] reports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Readiness(u16);

impl Readiness {
    pub const NONE: Self = Self(0);
    /// A read or receive gives something, or says that nothing comes any more, without a wait.
    pub const READABLE: Self = Self(1);
    /// There is room for something, or nobody has the other end any more.
    pub const WRITABLE: Self = Self(2);
    /// Nobody has the other end any more. It is reported even if it isn't asked for.
    pub const CLOSED: Self = Self(4);

    const ALL: u16 = 7;

    /// `None` if a bit has no meaning.
    pub const fn from_bits(bits: u16) -> Option<Self> {
        if bits & !Self::ALL == 0 { Some(Self(bits)) } else { None }
    }

    pub const fn bits(self) -> u16 {
        self.0
    }

    pub const fn contains(self, readiness: Self) -> bool {
        self.0 & readiness.0 == readiness.0
    }
}

impl BitOr for Readiness {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// One descriptor that a program waits for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct RawPollEntry {
    pub descriptor: u32,
    /// Bits of [`Readiness`].
    pub wanted: u16,
    /// The kernel writes bits of [`Readiness`] here.
    pub ready: u16,
}

impl RawPollEntry {
    pub fn from_bytes(bytes: [u8; size_of::<Self>()]) -> Self {
        let word = u64::from_le_bytes(bytes);
        Self { descriptor: word as u32, wanted: (word >> 32) as u16, ready: (word >> 48) as u16 }
    }

    pub fn to_bytes(self) -> [u8; size_of::<Self>()] {
        (u64::from(self.ready) << 48 | u64::from(self.wanted) << 32 | u64::from(self.descriptor))
            .to_le_bytes()
    }
}

/// Two descriptors that belong together: the ends of a channel, or a new terminal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct RawPair {
    /// One end of a channel, or the side of a terminal that a window has.
    pub first: u32,
    /// The other end, or the side of a terminal that programs have.
    pub second: u32,
}

impl RawPair {
    pub fn from_bytes(bytes: [u8; size_of::<Self>()]) -> Self {
        let word = u64::from_le_bytes(bytes);
        Self { first: word as u32, second: (word >> 32) as u32 }
    }

    pub fn to_bytes(self) -> [u8; size_of::<Self>()] {
        (u64::from(self.second) << 32 | u64::from(self.first)).to_le_bytes()
    }
}

/// The screen as its owner sees it. Every pixel is a `u32` with blue in the lowest byte, then green,
/// then red. The highest byte is ignored.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct RawDisplay {
    /// In pixels.
    pub width: u32,
    pub height: u32,
}

impl RawDisplay {
    pub fn from_bytes(bytes: [u8; size_of::<Self>()]) -> Self {
        let word = u64::from_le_bytes(bytes);
        Self { width: word as u32, height: (word >> 32) as u32 }
    }

    pub fn to_bytes(self) -> [u8; size_of::<Self>()] {
        (u64::from(self.height) << 32 | u64::from(self.width)).to_le_bytes()
    }
}

/// A part of the screen, in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct RawRectangle {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl RawRectangle {
    pub fn from_bytes(bytes: [u8; size_of::<Self>()]) -> Self {
        let word = u128::from_le_bytes(bytes);
        Self {
            x: word as u32,
            y: (word >> 32) as u32,
            width: (word >> 64) as u32,
            height: (word >> 96) as u32,
        }
    }
}

/// What a [`RawInputEvent`] is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum InputKind {
    KeyPressed = 1,
    /// The key is held down, and counts once more.
    KeyRepeated = 2,
    KeyReleased = 3,
    /// The pointer has moved by `x` to the right and `y` down.
    PointerMoved = 4,
    ButtonPressed = 5,
    ButtonReleased = 6,
    /// The wheel was turned by `y` steps towards the user.
    WheelTurned = 7,
    /// Events were lost because nobody read them. All keys and buttons count as released.
    Lost = 8,
}

impl InputKind {
    pub const fn from_number(number: u32) -> Option<Self> {
        match number {
            1 => Some(Self::KeyPressed),
            2 => Some(Self::KeyRepeated),
            3 => Some(Self::KeyReleased),
            4 => Some(Self::PointerMoved),
            5 => Some(Self::ButtonPressed),
            6 => Some(Self::ButtonReleased),
            7 => Some(Self::WheelTurned),
            8 => Some(Self::Lost),
            _ => None,
        }
    }
}

/// The numbers of the buttons of a mouse in [`RawInputEvent::code`].
pub mod buttons {
    pub const LEFT: u32 = 1;
    pub const RIGHT: u32 = 2;
    pub const MIDDLE: u32 = 3;
}

/// Bits of [`RawInputEvent::modifiers`].
pub mod modifiers {
    pub const SHIFT: u32 = 1;
    pub const CONTROL: u32 = 2;
    pub const ALT: u32 = 4;
    pub const SYSTEM: u32 = 8;
    pub const CAPS_LOCK: u32 = 16;
    pub const NUM_LOCK: u32 = 32;
}

/// Something that a keyboard or mouse did. Fields without a meaning for its kind are zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct RawInputEvent {
    /// An [`InputKind`].
    pub kind: u32,
    /// The usage of the key on the keyboard page of the USB HID tables, or the number of a button.
    pub code: u32,
    pub x: i32,
    pub y: i32,
    /// Bits of [`modifiers`] that held at that time.
    pub modifiers: u32,
    /// The printable ASCII character that the key gives with these modifiers, or zero.
    pub character: u32,
}

impl RawInputEvent {
    pub fn from_bytes(bytes: [u8; size_of::<Self>()]) -> Self {
        let mut fields = [0; 6];
        for (field, bytes) in fields.iter_mut().zip(bytes.as_chunks().0) {
            *field = u32::from_le_bytes(*bytes);
        }
        let [kind, code, x, y, modifiers, character] = fields;
        Self { kind, code, x: x as i32, y: y as i32, modifiers, character }
    }

    pub fn to_bytes(self) -> [u8; size_of::<Self>()] {
        let fields =
            [self.kind, self.code, self.x as u32, self.y as u32, self.modifiers, self.character];
        let mut bytes = [0; size_of::<Self>()];
        for (target, field) in bytes.chunks_exact_mut(4).zip(fields) {
            target.copy_from_slice(&field.to_le_bytes());
        }
        bytes
    }
}

const _: () = {
    assert!(size_of::<RawPollEntry>() == 8);
    assert!(size_of::<RawPair>() == 8);
    assert!(size_of::<RawDisplay>() == 8);
    assert!(size_of::<RawRectangle>() == 16);
    assert!(size_of::<RawInputEvent>() == 24);
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_have_the_layout_of_the_structures() {
        let entry = RawPollEntry { descriptor: 0x0403_0201, wanted: 0x0605, ready: 0x0807 };
        assert_eq!(entry.to_bytes(), [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(RawPollEntry::from_bytes(entry.to_bytes()), entry);

        let pair = RawPair { first: 1, second: 2 };
        assert_eq!(RawPair::from_bytes(pair.to_bytes()), pair);
        let size = RawDisplay { width: 1, height: 2 };
        assert_eq!(RawDisplay::from_bytes(size.to_bytes()), size);
        assert_eq!(pair.to_bytes(), [1, 0, 0, 0, 2, 0, 0, 0]);
        assert_eq!(RawDisplay { width: 1, height: 2 }.to_bytes(), pair.to_bytes());

        let mut bytes = [0; 16];
        [bytes[0], bytes[4], bytes[8], bytes[12]] = [1, 2, 3, 4];
        let rectangle = RawRectangle { x: 1, y: 2, width: 3, height: 4 };
        assert_eq!(RawRectangle::from_bytes(bytes), rectangle);

        let event = RawInputEvent { kind: 4, code: 0, x: -1, y: 2, modifiers: 3, character: 5 };
        let bytes = event.to_bytes();
        assert_eq!(RawInputEvent::from_bytes(bytes), event);
        assert_eq!(bytes[..4], [4, 0, 0, 0]);
        assert_eq!(bytes[8..], [255, 255, 255, 255, 2, 0, 0, 0, 3, 0, 0, 0, 5, 0, 0, 0]);
    }

    #[test]
    fn numbers_name_their_kinds() {
        for number in 1..=8 {
            assert_eq!(InputKind::from_number(number).map(|kind| kind as u32), Some(number));
        }
        assert_eq!(InputKind::from_number(0), None);
        assert_eq!(InputKind::from_number(9), None);
    }

    #[test]
    fn unknown_readiness_is_refused() {
        assert_eq!(Readiness::from_bits(7).map(Readiness::bits), Some(7));
        assert_eq!(Readiness::from_bits(8), None);
        let both = Readiness::READABLE | Readiness::WRITABLE;
        assert!(both.contains(Readiness::WRITABLE) && !both.contains(Readiness::CLOSED));
    }
}
