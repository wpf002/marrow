//! Decodes scan code set 1, which the controller makes of the keyboard's set 2.

use crate::drivers::input::KeyCode;

const RELEASED: u8 = 0x80;
const EXTENDED: u8 = 0xe0;
/// Starts the three bytes of the pause key.
const EXTENDED_TWICE: u8 = 0xe1;
/// The keyboard's buffer was full. Translation turns one into the other.
const OVERRUN: [u8; 2] = [0x00, 0xff];
/// What a keyboard says when it has been plugged in, or that left shift was released.
const SELF_TEST_PASSED: u8 = 0xaa;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Key {
        key: KeyCode,
        is_pressed: bool,
    },
    /// Events are missing, so it isn't known which keys are down.
    EventsLost,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Prefix {
    #[default]
    None,
    Extended,
    /// The first byte after it is still to come.
    ExtendedTwice,
    /// With that byte.
    PauseStarted(u8),
}

#[derive(Default)]
pub struct Decoder {
    prefix: Prefix,
    is_left_shift_down: bool,
}

impl Decoder {
    /// Takes the next byte. Unknown codes are skipped.
    pub fn decode(&mut self, byte: u8) -> Option<Input> {
        let prefix = core::mem::take(&mut self.prefix);
        if OVERRUN.contains(&byte) {
            return Some(self.lose_events());
        }
        let is_pressed = byte & RELEASED == 0;
        let code = byte & !RELEASED;
        let key = match (prefix, byte) {
            (Prefix::None | Prefix::Extended, EXTENDED) => {
                self.prefix = Prefix::Extended;
                return None;
            }
            (Prefix::None | Prefix::Extended, EXTENDED_TWICE) => {
                self.prefix = Prefix::ExtendedTwice;
                return None;
            }
            (Prefix::ExtendedTwice, _) => {
                self.prefix = Prefix::PauseStarted(byte);
                return None;
            }
            (Prefix::PauseStarted(first), _) => match (first & !RELEASED, code) {
                (0x1d, 0x45) => KeyCode::Pause,
                _ => return None,
            },
            (Prefix::None, SELF_TEST_PASSED) if !self.is_left_shift_down => {
                return Some(self.lose_events());
            }
            (Prefix::None, _) => plain_key(code)?,
            (Prefix::Extended, _) => extended_key(code)?,
        };
        if key == KeyCode::LeftShift {
            self.is_left_shift_down = is_pressed;
        }
        Some(Input::Key { key, is_pressed })
    }

    fn lose_events(&mut self) -> Input {
        self.is_left_shift_down = false;
        Input::EventsLost
    }
}

fn plain_key(code: u8) -> Option<KeyCode> {
    use KeyCode::*;
    /// From code 1 on.
    const KEYS: [KeyCode; 0x54] = [
        Escape,
        Digit1,
        Digit2,
        Digit3,
        Digit4,
        Digit5,
        Digit6,
        Digit7,
        Digit8,
        Digit9,
        Digit0,
        Minus,
        Equal,
        Backspace,
        Tab,
        Q,
        W,
        E,
        R,
        T,
        Y,
        U,
        I,
        O,
        P,
        LeftBracket,
        RightBracket,
        Enter,
        LeftControl,
        A,
        S,
        D,
        F,
        G,
        H,
        J,
        K,
        L,
        Semicolon,
        Quote,
        Backquote,
        LeftShift,
        Backslash,
        Z,
        X,
        C,
        V,
        B,
        N,
        M,
        Comma,
        Period,
        Slash,
        RightShift,
        KeypadMultiply,
        LeftAlt,
        Space,
        CapsLock,
        F1,
        F2,
        F3,
        F4,
        F5,
        F6,
        F7,
        F8,
        F9,
        F10,
        NumLock,
        ScrollLock,
        Keypad7,
        Keypad8,
        Keypad9,
        KeypadSubtract,
        Keypad4,
        Keypad5,
        Keypad6,
        KeypadAdd,
        Keypad1,
        Keypad2,
        Keypad3,
        Keypad0,
        KeypadDecimal, // With alt held, print screen has a code of its own.
        PrintScreen,
    ];
    match code {
        0x56 => Some(ExtraBackslash),
        0x57 => Some(F11),
        0x58 => Some(F12),
        _ => KEYS.get(usize::from(code.checked_sub(1)?)).copied(),
    }
}

/// Leaves out the shift codes that the keyboard puts around some keys to cancel a real shift.
fn extended_key(code: u8) -> Option<KeyCode> {
    Some(match code {
        0x1c => KeyCode::KeypadEnter,
        0x1d => KeyCode::RightControl,
        0x35 => KeyCode::KeypadDivide,
        0x37 => KeyCode::PrintScreen,
        0x38 => KeyCode::RightAlt,
        // With control held, pause has a code of its own.
        0x46 => KeyCode::Pause,
        0x47 => KeyCode::Home,
        0x48 => KeyCode::Up,
        0x49 => KeyCode::PageUp,
        0x4b => KeyCode::Left,
        0x4d => KeyCode::Right,
        0x4f => KeyCode::End,
        0x50 => KeyCode::Down,
        0x51 => KeyCode::PageDown,
        0x52 => KeyCode::Insert,
        0x53 => KeyCode::Delete,
        0x5b => KeyCode::LeftSuper,
        0x5c => KeyCode::RightSuper,
        0x5d => KeyCode::Menu,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(bytes: &[u8]) -> Vec<Input> {
        let mut decoder = Decoder::default();
        bytes.iter().filter_map(|byte| decoder.decode(*byte)).collect()
    }

    fn down(key: KeyCode) -> Input {
        Input::Key { key, is_pressed: true }
    }

    fn up(key: KeyCode) -> Input {
        Input::Key { key, is_pressed: false }
    }

    #[test]
    fn plain_codes_cover_the_main_block() {
        for (code, key) in [
            (0x01, KeyCode::Escape),
            (0x0e, KeyCode::Backspace),
            (0x1c, KeyCode::Enter),
            (0x1e, KeyCode::A),
            (0x2a, KeyCode::LeftShift),
            (0x2c, KeyCode::Z),
            (0x36, KeyCode::RightShift),
            (0x39, KeyCode::Space),
            (0x44, KeyCode::F10),
            (0x45, KeyCode::NumLock),
            (0x53, KeyCode::KeypadDecimal),
            (0x54, KeyCode::PrintScreen),
            (0x58, KeyCode::F12),
        ] {
            assert_eq!(decode(&[code, code | RELEASED]), [down(key), up(key)], "{code:#x}");
        }
        assert_eq!(decode(&[0x55, 0x59, 0x7f, 0xfa, 0xfe]), []);
    }

    #[test]
    fn extended_codes_are_other_keys() {
        assert_eq!(
            decode(&[0xe0, 0x48, 0x48, 0xe0, 0xc8, 0xe0, 0xe0, 0x5b]),
            [down(KeyCode::Up), down(KeyCode::Keypad8), up(KeyCode::Up), down(KeyCode::LeftSuper)]
        );
    }

    #[test]
    fn fake_shifts_and_pause_are_understood() {
        let print_screen = [0xe0, 0x2a, 0xe0, 0x37, 0xe0, 0xb7, 0xe0, 0xaa];
        assert_eq!(decode(&print_screen), [down(KeyCode::PrintScreen), up(KeyCode::PrintScreen)]);
        let pause = [0xe1, 0x1d, 0x45, 0xe1, 0x9d, 0xc5, 0x1e];
        assert_eq!(decode(&pause), [down(KeyCode::Pause), up(KeyCode::Pause), down(KeyCode::A)]);
        assert_eq!(decode(&[0xe1, 0x1e, 0x45, 0x1e]), [down(KeyCode::A)]);
    }

    #[test]
    fn lost_events_and_a_new_keyboard_are_reported() {
        assert_eq!(decode(&[0xe0, 0xff, 0x48]), [Input::EventsLost, down(KeyCode::Keypad8)]);
        assert_eq!(decode(&[0x00]), [Input::EventsLost]);
        assert_eq!(
            decode(&[0x2a, 0xaa, 0xaa]),
            [down(KeyCode::LeftShift), up(KeyCode::LeftShift), Input::EventsLost]
        );
    }
}
