//! Keys of a serial terminal, which sends some of them as escape sequences.

use crate::Key;

const ESCAPE: u8 = 0x1b;
/// Longer sequences are no keys. The rest of one is taken for text then.
const LONGEST_PARAMETER: u8 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Text,
    /// A line feed now belongs to the carriage return before it.
    AfterReturn,
    AfterEscape,
    /// After `ESC O`.
    SingleShift,
    /// After `ESC [`. Holds the number so far, if the parameter is only that, and its length.
    Control {
        number: Option<u32>,
        length: u8,
    },
}

/// Turns the bytes from a serial terminal into keys.
#[derive(Debug)]
pub struct Decoder(State);

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    pub const fn new() -> Self {
        Self(State::Text)
    }

    /// Takes the next byte, which may complete a key. Sequences without a meaning are dropped.
    pub fn decode(&mut self, byte: u8) -> Option<Key> {
        match core::mem::replace(&mut self.0, State::Text) {
            State::AfterReturn if byte == b'\n' => None,
            State::Text | State::AfterReturn => self.decode_text(byte),
            State::AfterEscape => match byte {
                b'[' => {
                    self.0 = State::Control { number: Some(0), length: 0 };
                    None
                }
                b'O' => {
                    self.0 = State::SingleShift;
                    None
                }
                _ => self.decode_text(byte),
            },
            // A control character is no part of any sequence, so this one was cut off.
            _ if byte < b' ' => self.decode_text(byte),
            State::SingleShift => moving_key(byte),
            State::Control { number, length } => self.decode_control(byte, number, length),
        }
    }

    /// Gives up a sequence that has begun. For a pause after which nothing belongs to it any more.
    pub fn end_sequence(&mut self) {
        if self.0 != State::AfterReturn {
            self.0 = State::Text;
        }
    }

    fn decode_text(&mut self, byte: u8) -> Option<Key> {
        match byte {
            ESCAPE => self.0 = State::AfterEscape,
            b'\r' => self.0 = State::AfterReturn,
            _ => {}
        }
        Key::from_ascii(byte)
    }

    fn decode_control(&mut self, byte: u8, number: Option<u32>, length: u8) -> Option<Key> {
        match byte {
            b' '..=b'?' if length < LONGEST_PARAMETER => {
                let digit = char::from(byte).to_digit(10);
                let number = number.zip(digit).map(|(number, digit)| number * 10 + digit);
                self.0 = State::Control { number, length: length + 1 };
                None
            }
            b' '..=b'?' => self.decode_text(byte),
            b'~' => match number? {
                1 | 7 => Some(Key::Home),
                4 | 8 => Some(Key::End),
                3 => Some(Key::Delete),
                _ => None,
            },
            _ if length == 0 => moving_key(byte),
            _ => None,
        }
    }
}

/// The key for the last byte of a sequence without a parameter.
fn moving_key(byte: u8) -> Option<Key> {
    match byte {
        b'A' => Some(Key::Up),
        b'B' => Some(Key::Down),
        b'C' => Some(Key::Right),
        b'D' => Some(Key::Left),
        b'H' => Some(Key::Home),
        b'F' => Some(Key::End),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use random::Random;

    fn keys(bytes: &[u8]) -> Vec<Key> {
        let mut decoder = Decoder::new();
        bytes.iter().filter_map(|&byte| decoder.decode(byte)).collect()
    }

    #[test]
    fn text_and_control_characters() {
        assert_eq!(keys(b"a ~"), [b'a', b' ', b'~'].map(Key::Character));
        let expected = [
            Key::Home,
            Key::Interrupt,
            Key::EndOfInput,
            Key::End,
            Key::DeleteToEnd,
            Key::DeleteToStart,
            Key::InterruptAll,
        ];
        assert_eq!(keys(b"\x01\x03\x04\x05\x0b\x15\x1c"), expected);
        assert_eq!(keys(b"\x08\x7f"), [Key::Backspace; 2]);
        assert_eq!(keys(b"\0\t\x02\x1a\x80\xc3\xa9\xff"), []);
    }

    #[test]
    fn every_kind_of_line_end_is_one_enter() {
        assert_eq!(keys(b"\r"), [Key::Enter]);
        assert_eq!(keys(b"\n"), [Key::Enter]);
        assert_eq!(keys(b"\r\n\r\n\n"), [Key::Enter; 3]);
        assert_eq!(keys(b"\r\r\n"), [Key::Enter; 2]);
        assert_eq!(keys(b"\ra\n"), [Key::Enter, Key::Character(b'a'), Key::Enter]);
        let mut decoder = Decoder::new();
        assert_eq!(decoder.decode(b'\r'), Some(Key::Enter));
        decoder.end_sequence();
        assert_eq!(decoder.decode(b'\n'), None, "a pause doesn't part the two");
    }

    #[test]
    fn sequences_of_both_kinds() {
        let moving = [Key::Up, Key::Down, Key::Right, Key::Left, Key::Home, Key::End];
        assert_eq!(keys(b"\x1b[A\x1b[B\x1b[C\x1b[D\x1b[H\x1b[F"), moving);
        assert_eq!(keys(b"\x1bOA\x1bOB\x1bOC\x1bOD\x1bOH\x1bOF"), moving);
        let numbered = [Key::Home, Key::Delete, Key::End, Key::Home, Key::End];
        assert_eq!(keys(b"\x1b[1~\x1b[3~\x1b[4~\x1b[7~\x1b[8~"), numbered);
    }

    #[test]
    fn unknown_sequences_are_dropped_and_what_follows_is_not() {
        let after = |sequence: &[u8]| keys(&[sequence, b"xy"].concat());
        let expected = [b'x', b'y'].map(Key::Character);
        for sequence in [
            &b"\x1b[5~"[..],
            b"\x1b[1;5C",
            b"\x1b[?25h",
            b"\x1b[Z",
            b"\x1b[~",
            b"\x1b[3;2~",
            b"\x1bOP",
            b"\x1b",
            b"\x1b\x1b",
            b"\x1b[99999999~",
        ] {
            assert_eq!(after(sequence), expected, "{sequence:?}");
        }
    }

    #[test]
    fn a_control_character_ends_a_sequence_that_was_cut_off() {
        for start in [&b"\x1b"[..], b"\x1b[", b"\x1b[1", b"\x1b[1;5", b"\x1bO"] {
            assert_eq!(keys(&[start, b"\x03"].concat()), [Key::Interrupt], "{start:?}");
            assert_eq!(keys(&[start, b"\r"].concat()), [Key::Enter], "{start:?}");
            assert_eq!(keys(&[start, b"\x1b[A"].concat()), [Key::Up], "{start:?}");
            let mut decoder = Decoder::new();
            start.iter().for_each(|&byte| assert_eq!(decoder.decode(byte), None));
            decoder.end_sequence();
            assert_eq!(decoder.decode(b'A'), Some(Key::Character(b'A')), "{start:?}");
        }
    }

    #[test]
    fn no_input_makes_later_keys_disappear() {
        let mut random = Random::new(11);
        let mut decoder = Decoder::new();
        for _ in 0..2000 {
            for _ in 0..random.below(20) {
                let _key = decoder.decode(random.next_number() as u8);
            }
            decoder.end_sequence();
            assert_eq!(decoder.decode(b'q'), Some(Key::Character(b'q')));
        }
    }
}
