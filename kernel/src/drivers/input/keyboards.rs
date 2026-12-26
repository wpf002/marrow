//! Merges all keyboards into one stream of events.

use super::keys::{KeyCode, KeySet, Modifiers, typed_character};
use alloc::collections::VecDeque;

/// Events that wait for a reader.
pub const QUEUE_LENGTH: usize = 256;
const MOST_KEYBOARDS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    pub key: KeyCode,
    pub is_pressed: bool,
    /// After the event.
    pub modifiers: Modifiers,
    /// What the key types on a US keyboard. A release has it too.
    pub character: Option<char>,
}

/// What the lights of all keyboards show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lights {
    pub caps_lock: bool,
    pub num_lock: bool,
}

/// A place in the table of keyboards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyboardId(usize);

/// Readers see one keyboard: a key goes down with the first keyboard that presses it and up with the
/// last one that releases it. Between two presses of a key there is always a release, also if events
/// had to be dropped.
pub struct Keyboards {
    /// The keys that each keyboard holds down.
    held: [Option<KeySet>; MOST_KEYBOARDS],
    lights: Lights,
    queue: VecDeque<KeyEvent>,
    /// The keys that are down according to all events so far.
    announced: KeySet,
    /// Keys whose release found the queue full. It follows as soon as there is room.
    owed_releases: KeySet,
    dropped: u64,
}

impl Keyboards {
    pub const fn new() -> Self {
        Self {
            held: [None; MOST_KEYBOARDS],
            // People expect digits from a keypad.
            lights: Lights { caps_lock: false, num_lock: true },
            queue: VecDeque::new(),
            announced: KeySet::EMPTY,
            owed_releases: KeySet::EMPTY,
            dropped: 0,
        }
    }

    /// Returns `None` if there are too many keyboards.
    pub fn attach(&mut self) -> Option<KeyboardId> {
        // Later calls find the room already there, so events never allocate.
        self.queue.reserve_exact(QUEUE_LENGTH - self.queue.len());
        let index = self.held.iter().position(Option::is_none)?;
        self.held[index] = Some(KeySet::EMPTY);
        Some(KeyboardId(index))
    }

    /// Releases the keys that only this keyboard holds and forgets it.
    pub fn detach(&mut self, id: KeyboardId) {
        self.release_all(id);
        self.held[id.0] = None;
    }

    pub fn release_all(&mut self, id: KeyboardId) {
        self.set_held(id, KeySet::EMPTY);
    }

    /// Makes `held` the keys that are down on a keyboard. Keys go up first. Among those that go down
    /// modifiers are the first, so that they apply to the others.
    pub fn set_held(&mut self, id: KeyboardId, held: KeySet) {
        let Some(before) = self.held[id.0] else { return };
        for key in before.without(&held).iter() {
            self.set_key(id, key, false);
        }
        let pressed = held.without(&before);
        for key in pressed.iter().filter(|key| key.is_modifier()) {
            self.set_key(id, key, true);
        }
        for key in pressed.iter().filter(|key| !key.is_modifier()) {
            self.set_key(id, key, true);
        }
    }

    /// Repeated presses, which keyboards send while a key is down, change nothing.
    pub fn set_key(&mut self, id: KeyboardId, key: KeyCode, is_pressed: bool) {
        let was_held = self.all_held().contains(key);
        let Some(held) = &mut self.held[id.0] else { return };
        if is_pressed {
            held.insert(key);
        } else {
            held.remove(key);
        }
        let is_held = self.all_held().contains(key);
        if is_held == was_held {
            return;
        }
        match key {
            KeyCode::CapsLock if is_held => self.lights.caps_lock ^= true,
            KeyCode::NumLock if is_held => self.lights.num_lock ^= true,
            _ => {}
        }
        self.announce(key, is_held);
    }

    fn announce(&mut self, key: KeyCode, is_pressed: bool) {
        self.send_owed_releases();
        let has_room = self.owed_releases == KeySet::EMPTY && self.queue.len() < QUEUE_LENGTH;
        if is_pressed {
            if has_room {
                self.announced.insert(key);
                self.queue.push_back(self.event(key, true));
            } else {
                self.dropped += 1;
            }
        } else if self.announced.contains(key) {
            if has_room {
                self.announced.remove(key);
                self.queue.push_back(self.event(key, false));
            } else {
                self.owed_releases.insert(key);
            }
        } else {
            // Its press was dropped as well.
            self.dropped += 1;
        }
    }

    fn send_owed_releases(&mut self) {
        for key in self.owed_releases.iter() {
            if self.queue.len() == QUEUE_LENGTH {
                return;
            }
            self.owed_releases.remove(key);
            self.announced.remove(key);
            self.queue.push_back(self.event(key, false));
        }
    }

    pub fn next_event(&mut self) -> Option<KeyEvent> {
        let event = self.queue.pop_front();
        self.send_owed_releases();
        event
    }

    /// Events that no reader took in time.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    fn event(&self, key: KeyCode, is_pressed: bool) -> KeyEvent {
        let modifiers = self.modifiers();
        KeyEvent { key, is_pressed, modifiers, character: typed_character(key, modifiers) }
    }

    fn all_held(&self) -> KeySet {
        self.held.iter().flatten().fold(KeySet::EMPTY, |all, held| all.union(held))
    }

    pub fn lights(&self) -> Lights {
        self.lights
    }

    pub fn modifiers(&self) -> Modifiers {
        let held = self.all_held();
        Modifiers {
            left_shift: held.contains(KeyCode::LeftShift),
            right_shift: held.contains(KeyCode::RightShift),
            left_control: held.contains(KeyCode::LeftControl),
            right_control: held.contains(KeyCode::RightControl),
            left_alt: held.contains(KeyCode::LeftAlt),
            right_alt: held.contains(KeyCode::RightAlt),
            left_super: held.contains(KeyCode::LeftSuper),
            right_super: held.contains(KeyCode::RightSuper),
            caps_lock: self.lights.caps_lock,
            num_lock: self.lights.num_lock,
        }
    }
}

impl Default for Keyboards {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn next(keyboards: &mut Keyboards) -> Option<(KeyCode, bool, Option<char>)> {
        keyboards.next_event().map(|event| (event.key, event.is_pressed, event.character))
    }

    #[test]
    fn repeated_presses_give_one_event() {
        let mut keyboards = Keyboards::new();
        let keyboard = keyboards.attach().unwrap();
        for is_pressed in [true, true, false, false] {
            keyboards.set_key(keyboard, KeyCode::A, is_pressed);
        }
        assert_eq!(next(&mut keyboards), Some((KeyCode::A, true, Some('a'))));
        assert_eq!(next(&mut keyboards), Some((KeyCode::A, false, Some('a'))));
        assert_eq!(next(&mut keyboards), None);
    }

    #[test]
    fn two_keyboards_act_as_one() {
        let mut keyboards = Keyboards::new();
        let [first, second] = [(); 2].map(|()| keyboards.attach().unwrap());
        keyboards.set_key(first, KeyCode::LeftShift, true);
        keyboards.set_key(second, KeyCode::LeftShift, true);
        keyboards.set_key(second, KeyCode::LeftShift, false);
        keyboards.set_key(second, KeyCode::A, true);
        assert_eq!(next(&mut keyboards), Some((KeyCode::LeftShift, true, None)));
        assert_eq!(next(&mut keyboards), Some((KeyCode::A, true, Some('A'))));
        keyboards.set_key(first, KeyCode::A, true);
        keyboards.detach(second);
        assert_eq!(next(&mut keyboards), None);
        keyboards.detach(first);
        assert_eq!(next(&mut keyboards), Some((KeyCode::A, false, Some('A'))));
        assert_eq!(next(&mut keyboards), Some((KeyCode::LeftShift, false, None)));
        assert_eq!(next(&mut keyboards), None);
    }

    #[test]
    fn a_new_set_of_keys_releases_first_and_presses_modifiers_first() {
        let mut keyboards = Keyboards::new();
        let keyboard = keyboards.attach().unwrap();
        keyboards.set_held(keyboard, KeySet::from_iter([KeyCode::B, KeyCode::RightShift]));
        keyboards.set_held(keyboard, KeySet::from_iter([KeyCode::A]));
        let events: Vec<_> = core::iter::from_fn(|| next(&mut keyboards)).collect();
        assert_eq!(
            events,
            [
                (KeyCode::RightShift, true, None),
                (KeyCode::B, true, Some('B')),
                (KeyCode::B, false, Some('B')),
                (KeyCode::RightShift, false, None),
                (KeyCode::A, true, Some('a')),
            ]
        );
    }

    #[test]
    fn caps_lock_changes_with_each_press() {
        let mut keyboards = Keyboards::new();
        let keyboard = keyboards.attach().unwrap();
        for (is_pressed, expected) in [(true, true), (false, true), (true, false), (false, false)] {
            keyboards.set_key(keyboard, KeyCode::CapsLock, is_pressed);
            assert_eq!(keyboards.next_event().unwrap().modifiers.caps_lock, expected);
        }
    }

    #[test]
    fn num_lock_begins_on_and_all_keyboards_share_it() {
        let mut keyboards = Keyboards::new();
        let [first, second] = [(); 2].map(|()| keyboards.attach().unwrap());
        assert_eq!(keyboards.lights(), Lights { caps_lock: false, num_lock: true });
        keyboards.set_key(second, KeyCode::Keypad7, true);
        assert_eq!(next(&mut keyboards), Some((KeyCode::Keypad7, true, Some('7'))));
        keyboards.set_key(first, KeyCode::NumLock, true);
        assert_eq!(keyboards.lights(), Lights { caps_lock: false, num_lock: false });
        keyboards.set_key(second, KeyCode::Keypad8, true);
        assert_eq!(next(&mut keyboards), Some((KeyCode::NumLock, true, None)));
        assert_eq!(next(&mut keyboards), Some((KeyCode::Keypad8, true, None)));
    }

    #[test]
    fn a_full_queue_drops_presses_and_keeps_releases() {
        let mut keyboards = Keyboards::new();
        let keyboard = keyboards.attach().unwrap();
        keyboards.set_key(keyboard, KeyCode::LeftShift, true);
        while keyboards.queue.len() < QUEUE_LENGTH {
            let is_pressed = !keyboards.all_held().contains(KeyCode::A);
            keyboards.set_key(keyboard, KeyCode::A, is_pressed);
        }
        // A is down now, and the reader has seen both keys go down.
        keyboards.set_key(keyboard, KeyCode::B, true);
        keyboards.set_key(keyboard, KeyCode::LeftShift, false);
        keyboards.set_key(keyboard, KeyCode::LeftShift, true);
        keyboards.set_key(keyboard, KeyCode::A, false);
        assert_eq!((keyboards.queue.len(), keyboards.dropped()), (QUEUE_LENGTH, 2));
        let mut down = KeySet::EMPTY;
        while let Some(event) = keyboards.next_event() {
            let changes =
                if event.is_pressed { down.insert(event.key) } else { down.remove(event.key) };
            assert!(changes, "{event:?}");
        }
        assert_eq!(down, KeySet::EMPTY);
        keyboards.set_key(keyboard, KeyCode::C, true);
        assert_eq!(next(&mut keyboards), Some((KeyCode::C, true, Some('C'))));
    }

    #[test]
    fn there_is_a_limit_for_keyboards() {
        let mut keyboards = Keyboards::new();
        let ids: Vec<_> = core::iter::from_fn(|| keyboards.attach()).collect();
        assert_eq!(ids.len(), MOST_KEYBOARDS);
        keyboards.detach(ids[3]);
        assert_eq!(keyboards.attach(), Some(ids[3]));
    }
}
