//! Physical keys and what they mean on a US keyboard.

/// The first usage id of the modifier keys, which come last.
const FIRST_MODIFIER: u8 = 0xe0;

macro_rules! key_codes {
    ($($name:ident = $usage:literal,)*) => {
        /// A key by its place on a US keyboard, whatever is printed on it. The values are the usage
        /// ids of the USB HID keyboard page.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(u8)]
        pub enum KeyCode {
            $($name = $usage,)*
        }

        impl KeyCode {
            /// `None` for keys that this kernel doesn't know, such as media keys.
            pub fn from_usage(usage: u8) -> Option<Self> {
                match usage {
                    $($usage => Some(Self::$name),)*
                    // European keyboards have this key in place of the backslash.
                    0x32 => Some(Self::Backslash),
                    _ => None,
                }
            }
        }
    };
}

key_codes! {
    A = 0x04, B = 0x05, C = 0x06, D = 0x07, E = 0x08, F = 0x09, G = 0x0a, H = 0x0b, I = 0x0c,
    J = 0x0d, K = 0x0e, L = 0x0f, M = 0x10, N = 0x11, O = 0x12, P = 0x13, Q = 0x14, R = 0x15,
    S = 0x16, T = 0x17, U = 0x18, V = 0x19, W = 0x1a, X = 0x1b, Y = 0x1c, Z = 0x1d,
    Digit1 = 0x1e, Digit2 = 0x1f, Digit3 = 0x20, Digit4 = 0x21, Digit5 = 0x22,
    Digit6 = 0x23, Digit7 = 0x24, Digit8 = 0x25, Digit9 = 0x26, Digit0 = 0x27,
    Enter = 0x28, Escape = 0x29, Backspace = 0x2a, Tab = 0x2b, Space = 0x2c,
    Minus = 0x2d, Equal = 0x2e, LeftBracket = 0x2f, RightBracket = 0x30, Backslash = 0x31,
    Semicolon = 0x33, Quote = 0x34, Backquote = 0x35, Comma = 0x36, Period = 0x37, Slash = 0x38,
    CapsLock = 0x39,
    F1 = 0x3a, F2 = 0x3b, F3 = 0x3c, F4 = 0x3d, F5 = 0x3e, F6 = 0x3f,
    F7 = 0x40, F8 = 0x41, F9 = 0x42, F10 = 0x43, F11 = 0x44, F12 = 0x45,
    PrintScreen = 0x46, ScrollLock = 0x47, Pause = 0x48,
    Insert = 0x49, Home = 0x4a, PageUp = 0x4b, Delete = 0x4c, End = 0x4d, PageDown = 0x4e,
    Right = 0x4f, Left = 0x50, Down = 0x51, Up = 0x52,
    NumLock = 0x53, KeypadDivide = 0x54, KeypadMultiply = 0x55, KeypadSubtract = 0x56,
    KeypadAdd = 0x57, KeypadEnter = 0x58,
    Keypad1 = 0x59, Keypad2 = 0x5a, Keypad3 = 0x5b, Keypad4 = 0x5c, Keypad5 = 0x5d,
    Keypad6 = 0x5e, Keypad7 = 0x5f, Keypad8 = 0x60, Keypad9 = 0x61, Keypad0 = 0x62,
    KeypadDecimal = 0x63,
    // Between left shift and Z on European keyboards.
    ExtraBackslash = 0x64,
    Menu = 0x65,
    LeftControl = 0xe0, LeftShift = 0xe1, LeftAlt = 0xe2, LeftSuper = 0xe3,
    RightControl = 0xe4, RightShift = 0xe5, RightAlt = 0xe6, RightSuper = 0xe7,
}

impl KeyCode {
    pub fn is_modifier(self) -> bool {
        self as u8 >= FIRST_MODIFIER
    }

    /// What the key types without and with shift.
    fn characters(self) -> Option<(char, char)> {
        const LETTERS: &[u8; 26] = b"abcdefghijklmnopqrstuvwxyz";
        let usage = self as u8;
        if let Some(letter) = usage.checked_sub(Self::A as u8).and_then(|n| LETTERS.get(n as usize))
        {
            return Some((char::from(*letter), char::from(letter.to_ascii_uppercase())));
        }
        Some(match self {
            Self::Digit1 => ('1', '!'),
            Self::Digit2 => ('2', '@'),
            Self::Digit3 => ('3', '#'),
            Self::Digit4 => ('4', '$'),
            Self::Digit5 => ('5', '%'),
            Self::Digit6 => ('6', '^'),
            Self::Digit7 => ('7', '&'),
            Self::Digit8 => ('8', '*'),
            Self::Digit9 => ('9', '('),
            Self::Digit0 => ('0', ')'),
            Self::Minus => ('-', '_'),
            Self::Equal => ('=', '+'),
            Self::LeftBracket => ('[', '{'),
            Self::RightBracket => (']', '}'),
            Self::Backslash | Self::ExtraBackslash => ('\\', '|'),
            Self::Semicolon => (';', ':'),
            Self::Quote => ('\'', '"'),
            Self::Backquote => ('`', '~'),
            Self::Comma => (',', '<'),
            Self::Period => ('.', '>'),
            Self::Slash => ('/', '?'),
            other => {
                let character = other.unshifted_character()?;
                (character, character)
            }
        })
    }

    /// Keys that shift doesn't change. The keypad always types digits, as with num lock on.
    fn unshifted_character(self) -> Option<char> {
        Some(match self {
            Self::Enter | Self::KeypadEnter => '\n',
            Self::Tab => '\t',
            Self::Space => ' ',
            Self::Backspace => '\u{8}',
            Self::Escape => '\u{1b}',
            Self::KeypadDivide => '/',
            Self::KeypadMultiply => '*',
            Self::KeypadSubtract => '-',
            Self::KeypadAdd => '+',
            Self::KeypadDecimal => '.',
            Self::Keypad0 => '0',
            Self::Keypad1 => '1',
            Self::Keypad2 => '2',
            Self::Keypad3 => '3',
            Self::Keypad4 => '4',
            Self::Keypad5 => '5',
            Self::Keypad6 => '6',
            Self::Keypad7 => '7',
            Self::Keypad8 => '8',
            Self::Keypad9 => '9',
            _ => return None,
        })
    }
}

/// The state of the keys that change what others mean.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub left_shift: bool,
    pub right_shift: bool,
    pub left_control: bool,
    pub right_control: bool,
    pub left_alt: bool,
    pub right_alt: bool,
    pub left_super: bool,
    pub right_super: bool,
    /// Changes with every press of the key.
    pub caps_lock: bool,
    pub num_lock: bool,
}

impl Modifiers {
    pub fn has_shift(self) -> bool {
        self.left_shift || self.right_shift
    }

    /// True if keys are commands now and don't type anything.
    pub fn makes_commands(self) -> bool {
        self.left_control
            || self.right_control
            || self.left_alt
            || self.right_alt
            || self.left_super
            || self.right_super
    }
}

/// The key that this one stands for. A keypad has digits or other keys on it, which Num Lock and
/// Shift select.
pub fn effective_key(key: KeyCode, modifiers: Modifiers) -> KeyCode {
    if modifiers.num_lock != modifiers.has_shift() {
        return key;
    }
    match key {
        KeyCode::Keypad0 => KeyCode::Insert,
        KeyCode::Keypad1 => KeyCode::End,
        KeyCode::Keypad2 => KeyCode::Down,
        KeyCode::Keypad3 => KeyCode::PageDown,
        KeyCode::Keypad4 => KeyCode::Left,
        KeyCode::Keypad6 => KeyCode::Right,
        KeyCode::Keypad7 => KeyCode::Home,
        KeyCode::Keypad8 => KeyCode::Up,
        KeyCode::Keypad9 => KeyCode::PageUp,
        KeyCode::KeypadDecimal => KeyCode::Delete,
        _ => key,
    }
}

/// What a key types on a US keyboard.
pub fn typed_character(key: KeyCode, modifiers: Modifiers) -> Option<char> {
    if modifiers.makes_commands() {
        return None;
    }
    let (plain, shifted) = effective_key(key, modifiers).characters()?;
    let is_shifted = modifiers.has_shift() != (modifiers.caps_lock && plain.is_ascii_lowercase());
    Some(if is_shifted { shifted } else { plain })
}

/// A set of keys.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeySet([u64; 4]);

impl KeySet {
    pub const EMPTY: Self = Self([0; 4]);

    fn place(key: KeyCode) -> (usize, u64) {
        let usage = key as usize;
        (usage / u64::BITS as usize, 1 << (usage % u64::BITS as usize))
    }

    pub fn contains(&self, key: KeyCode) -> bool {
        let (word, bit) = Self::place(key);
        self.0[word] & bit != 0
    }

    /// Returns true if the key wasn't in the set.
    pub fn insert(&mut self, key: KeyCode) -> bool {
        let (word, bit) = Self::place(key);
        let is_new = self.0[word] & bit == 0;
        self.0[word] |= bit;
        is_new
    }

    /// Returns true if the key was in the set.
    pub fn remove(&mut self, key: KeyCode) -> bool {
        let (word, bit) = Self::place(key);
        let was_there = self.0[word] & bit != 0;
        self.0[word] &= !bit;
        was_there
    }

    pub fn union(&self, other: &Self) -> Self {
        Self(core::array::from_fn(|word| self.0[word] | other.0[word]))
    }

    pub fn without(&self, other: &Self) -> Self {
        Self(core::array::from_fn(|word| self.0[word] & !other.0[word]))
    }

    /// In the order of their usage ids, so modifiers come last.
    pub fn iter(self) -> impl Iterator<Item = KeyCode> {
        (0..=u8::MAX)
            .filter_map(|usage| KeyCode::from_usage(usage).filter(|key| *key as u8 == usage))
            .filter(move |key| self.contains(*key))
    }
}

impl FromIterator<KeyCode> for KeySet {
    fn from_iter<Keys: IntoIterator<Item = KeyCode>>(keys: Keys) -> Self {
        let mut set = Self::EMPTY;
        for key in keys {
            set.insert(key);
        }
        set
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Modifiers = Modifiers {
        left_shift: false,
        right_shift: false,
        left_control: false,
        right_control: false,
        left_alt: false,
        right_alt: false,
        left_super: false,
        right_super: false,
        caps_lock: false,
        num_lock: false,
    };

    #[test]
    fn the_us_layout_types_every_printable_ascii_character() {
        let shift = Modifiers { right_shift: true, ..NONE };
        let mut typed: Vec<char> = (0..=u8::MAX)
            .filter_map(KeyCode::from_usage)
            .flat_map(|key| [typed_character(key, NONE), typed_character(key, shift)])
            .flatten()
            .filter(|character| !character.is_control())
            .collect();
        typed.sort_unstable();
        typed.dedup();
        assert_eq!(typed, (' '..='~').collect::<Vec<char>>());
    }

    #[test]
    fn caps_lock_changes_letters_only() {
        let caps = Modifiers { caps_lock: true, ..NONE };
        let both = Modifiers { left_shift: true, ..caps };
        assert_eq!(typed_character(KeyCode::Q, caps), Some('Q'));
        assert_eq!(typed_character(KeyCode::Q, both), Some('q'));
        assert_eq!(typed_character(KeyCode::Digit2, caps), Some('2'));
        assert_eq!(typed_character(KeyCode::Digit2, both), Some('@'));
        assert_eq!(typed_character(KeyCode::Q, Modifiers { left_control: true, ..NONE }), None);
        assert_eq!(typed_character(KeyCode::F1, NONE), None);
    }

    #[test]
    fn num_lock_and_shift_select_what_the_keypad_means() {
        let locked = Modifiers { num_lock: true, ..NONE };
        let shifted = Modifiers { left_shift: true, ..NONE };
        let both = Modifiers { left_shift: true, ..locked };
        for digits in [locked, shifted] {
            assert_eq!(typed_character(KeyCode::Keypad4, digits), Some('4'));
            assert_eq!(typed_character(KeyCode::KeypadDecimal, digits), Some('.'));
        }
        for other in [NONE, both] {
            assert_eq!(effective_key(KeyCode::Keypad4, other), KeyCode::Left);
            assert_eq!(effective_key(KeyCode::KeypadDecimal, other), KeyCode::Delete);
            assert_eq!(typed_character(KeyCode::Keypad4, other), None);
            assert_eq!(typed_character(KeyCode::KeypadAdd, other), Some('+'));
            assert_eq!(effective_key(KeyCode::A, other), KeyCode::A);
        }
    }

    #[test]
    fn unknown_usages_are_no_keys() {
        for usage in [0, 1, 3, 0x66, 0xdf, 0xe8, 0xff] {
            assert_eq!(KeyCode::from_usage(usage), None, "{usage:#x}");
        }
        assert_eq!(KeyCode::from_usage(0x32), Some(KeyCode::Backslash));
    }

    #[test]
    fn sets_hold_each_key_once() {
        let mut set = KeySet::EMPTY;
        assert!(set.insert(KeyCode::RightSuper) && set.insert(KeyCode::A));
        assert!(!set.insert(KeyCode::A));
        assert_eq!(set.iter().collect::<Vec<_>>(), [KeyCode::A, KeyCode::RightSuper]);
        assert_eq!(set.without(&KeySet::from_iter([KeyCode::A])).iter().count(), 1);
        assert!(set.remove(KeyCode::A) && !set.remove(KeyCode::A) && !set.contains(KeyCode::A));
    }
}
