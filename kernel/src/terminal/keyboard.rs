//! What the keys of a keyboard mean to a terminal.

use crate::drivers::input::keys::{effective_key, typed_character};
use crate::drivers::input::{KeyCode, KeyEvent, Modifiers};
use terminal::Key;

/// `None` for releases and for keys without a meaning.
pub fn key_for(event: &KeyEvent) -> Option<Key> {
    let KeyEvent { key, is_pressed, modifiers, character } = *event;
    if !is_pressed {
        return None;
    }
    if modifiers.left_control || modifiers.right_control {
        let modifiers = Modifiers { left_control: false, right_control: false, ..modifiers };
        return control_key(typed_character(key, modifiers)?);
    }
    if modifiers.makes_commands() {
        return None;
    }
    match effective_key(key, modifiers) {
        KeyCode::Left => Some(Key::Left),
        KeyCode::Right => Some(Key::Right),
        KeyCode::Up => Some(Key::Up),
        KeyCode::Down => Some(Key::Down),
        KeyCode::Home => Some(Key::Home),
        KeyCode::End => Some(Key::End),
        KeyCode::Delete => Some(Key::Delete),
        _ => Key::from_ascii(u8::try_from(character?).ok()?),
    }
}

/// Ctrl with a key that types `character` on its own.
fn control_key(character: char) -> Option<Key> {
    let character = u8::try_from(character).ok()?.to_ascii_uppercase();
    match character {
        b'A'..=b'Z' | b'\\' => Key::from_ascii(character & 0x1f),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(key: KeyCode, modifiers: Modifiers) -> Option<Key> {
        let character = typed_character(key, modifiers);
        key_for(&KeyEvent { key, is_pressed: true, modifiers, character })
    }

    #[test]
    fn keys_type_characters_or_move_the_cursor() {
        let none = Modifiers::default();
        let shift = Modifiers { left_shift: true, ..none };
        assert_eq!(press(KeyCode::A, none), Some(Key::Character(b'a')));
        assert_eq!(press(KeyCode::A, shift), Some(Key::Character(b'A')));
        assert_eq!(press(KeyCode::Enter, none), Some(Key::Enter));
        assert_eq!(press(KeyCode::Backspace, none), Some(Key::Backspace));
        assert_eq!(press(KeyCode::Home, none), Some(Key::Home));
        assert_eq!(press(KeyCode::Delete, shift), Some(Key::Delete));
        assert_eq!(press(KeyCode::Keypad7, none), Some(Key::Home));
        assert_eq!(press(KeyCode::Keypad7, shift), Some(Key::Character(b'7')));
        for unused in [KeyCode::Escape, KeyCode::Tab, KeyCode::F1, KeyCode::LeftShift] {
            assert_eq!(press(unused, none), None, "{unused:?}");
        }
    }

    #[test]
    fn control_makes_commands_with_and_without_shift() {
        let control = Modifiers { right_control: true, ..Modifiers::default() };
        let locked = Modifiers { caps_lock: true, left_shift: true, ..control };
        for modifiers in [control, locked] {
            assert_eq!(press(KeyCode::C, modifiers), Some(Key::Interrupt));
            assert_eq!(press(KeyCode::D, modifiers), Some(Key::EndOfInput));
        }
        assert_eq!(press(KeyCode::Backslash, control), Some(Key::InterruptAll));
        assert_eq!(press(KeyCode::Digit1, control), None);
        assert_eq!(press(KeyCode::Left, control), None);
        assert_eq!(press(KeyCode::C, Modifiers { left_alt: true, ..control }), None);
        assert_eq!(press(KeyCode::C, Modifiers { left_super: true, ..Modifiers::default() }), None);
    }

    #[test]
    fn a_release_is_no_key() {
        let event = KeyEvent {
            key: KeyCode::A,
            is_pressed: false,
            modifiers: Modifiers::default(),
            character: None,
        };
        assert_eq!(key_for(&event), None);
    }
}
