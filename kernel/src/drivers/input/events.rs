//! Input for the program that has the display.

use super::keys::effective_key;
use super::{KeyEvent, Modifiers};
use abi::limits::INPUT_EVENTS;
use abi::{InputKind, RawInputEvent, modifiers as bits};

/// Events that wait until the program reads them.
pub struct EventQueue {
    events: [RawInputEvent; INPUT_EVENTS],
    start: usize,
    length: usize,
}

const NO_EVENT: RawInputEvent =
    RawInputEvent { kind: 0, code: 0, x: 0, y: 0, modifiers: 0, character: 0 };

impl EventQueue {
    pub const fn new() -> Self {
        Self { events: [NO_EVENT; INPUT_EVENTS], start: 0, length: 0 }
    }

    pub fn is_empty(&self) -> bool {
        self.length == 0
    }

    pub fn clear(&mut self) {
        self.length = 0;
    }

    /// Movements in a row become one. If there is no room, everything makes place for
    /// [`InputKind::Lost`], so that what follows is right again.
    pub fn push(&mut self, event: RawInputEvent) {
        if self.join_movement(&event) {
            return;
        }
        if self.length == INPUT_EVENTS {
            self.clear();
            self.add(RawInputEvent { kind: InputKind::Lost as u32, ..NO_EVENT });
        }
        self.add(event);
    }

    fn join_movement(&mut self, event: &RawInputEvent) -> bool {
        if self.is_empty() || event.kind != InputKind::PointerMoved as u32 {
            return false;
        }
        let last = &mut self.events[(self.start + self.length - 1) % INPUT_EVENTS];
        if last.kind != event.kind || last.modifiers != event.modifiers {
            return false;
        }
        last.x = last.x.saturating_add(event.x);
        last.y = last.y.saturating_add(event.y);
        true
    }

    fn add(&mut self, event: RawInputEvent) {
        self.events[(self.start + self.length) % INPUT_EVENTS] = event;
        self.length += 1;
    }

    pub fn pop(&mut self) -> Option<RawInputEvent> {
        if self.is_empty() {
            return None;
        }
        // A key can be part of a password.
        let event = core::mem::replace(&mut self.events[self.start], NO_EVENT);
        self.start = (self.start + 1) % INPUT_EVENTS;
        self.length -= 1;
        Some(event)
    }
}

impl Default for EventQueue {
    fn default() -> Self {
        Self::new()
    }
}

pub fn modifier_bits(modifiers: Modifiers) -> u32 {
    [
        (modifiers.has_shift(), bits::SHIFT),
        (modifiers.left_control || modifiers.right_control, bits::CONTROL),
        (modifiers.left_alt || modifiers.right_alt, bits::ALT),
        (modifiers.left_super || modifiers.right_super, bits::SYSTEM),
        (modifiers.caps_lock, bits::CAPS_LOCK),
        (modifiers.num_lock, bits::NUM_LOCK),
    ]
    .into_iter()
    .filter(|(is_set, _)| *is_set)
    .fold(0, |all, (_, bit)| all | bit)
}

/// What a program finds out about a key.
pub fn key_event(event: &KeyEvent, is_repeated: bool) -> RawInputEvent {
    let kind = match (event.is_pressed, is_repeated) {
        (true, false) => InputKind::KeyPressed,
        (true, true) => InputKind::KeyRepeated,
        (false, _) => InputKind::KeyReleased,
    };
    let character = event.character.filter(|character| matches!(character, ' '..='~'));
    RawInputEvent {
        kind: kind as u32,
        code: effective_key(event.key, event.modifiers) as u32,
        modifiers: modifier_bits(event.modifiers),
        character: character.map_or(0, u32::from),
        ..NO_EVENT
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::input::KeyCode;

    fn event(kind: InputKind, x: i32) -> RawInputEvent {
        RawInputEvent { kind: kind as u32, x, y: -x, ..NO_EVENT }
    }

    #[test]
    fn movements_in_a_row_become_one() {
        let mut queue = EventQueue::new();
        for moved in [1, 2, i32::MAX] {
            queue.push(event(InputKind::PointerMoved, moved));
        }
        queue.push(event(InputKind::ButtonPressed, 0));
        queue.push(event(InputKind::PointerMoved, 4));
        let joined = queue.pop().unwrap();
        assert_eq!((joined.x, joined.y), (i32::MAX, i32::MIN));
        assert_eq!(queue.pop(), Some(event(InputKind::ButtonPressed, 0)));
        assert_eq!(queue.pop(), Some(event(InputKind::PointerMoved, 4)));
        queue.push(event(InputKind::PointerMoved, 5));
        assert_eq!(queue.pop(), Some(event(InputKind::PointerMoved, 5)));
        assert_eq!(queue.pop(), None);
    }

    #[test]
    fn a_full_queue_says_that_events_were_lost() {
        let mut queue = EventQueue::new();
        for number in 0..=INPUT_EVENTS as i32 {
            queue.push(event(InputKind::KeyPressed, number));
        }
        assert_eq!(queue.pop().map(|event| event.kind), Some(InputKind::Lost as u32));
        assert_eq!(queue.pop(), Some(event(InputKind::KeyPressed, INPUT_EVENTS as i32)));
        assert!(queue.is_empty());
    }

    #[test]
    fn keys_carry_their_modifiers_and_printable_characters() {
        let modifiers = Modifiers { right_shift: true, left_alt: true, ..Modifiers::default() };
        let key = |key, is_pressed, character| KeyEvent { key, is_pressed, modifiers, character };
        let pressed = key_event(&key(KeyCode::A, true, Some('A')), false);
        assert_eq!((pressed.kind, pressed.code, pressed.character), (1, 4, 65));
        assert_eq!(pressed.modifiers, bits::SHIFT | bits::ALT);
        assert_eq!(key_event(&key(KeyCode::Enter, true, Some('\n')), true).character, 0);
        assert_eq!(key_event(&key(KeyCode::Enter, true, None), true).kind, 2);
        assert_eq!(key_event(&key(KeyCode::Enter, false, None), true).kind, 3);
        assert_eq!(key_event(&key(KeyCode::Keypad8, true, None), false).code, 0x60);
        let locked = KeyEvent {
            modifiers: Modifiers { num_lock: true, ..modifiers },
            ..key(KeyCode::Keypad8, true, None)
        };
        let up = key_event(&locked, false);
        assert_eq!((up.code, up.modifiers & bits::NUM_LOCK), (KeyCode::Up as u32, bits::NUM_LOCK));
    }
}
