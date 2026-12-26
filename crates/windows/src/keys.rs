//! The keys that mean something to the desktop and its programs.

use abi::{InputKind, RawInputEvent, modifiers};

/// Usages on the keyboard page of the USB HID tables.
pub mod usage {
    pub const C: u32 = 0x06;
    pub const LETTERS: core::ops::RangeInclusive<u32> = 0x04..=0x1d;
    pub const R: u32 = 0x15;
    pub const ENTER: u32 = 0x28;
    pub const ESCAPE: u32 = 0x29;
    pub const BACKSPACE: u32 = 0x2a;
    pub const TAB: u32 = 0x2b;
    pub const SPACE: u32 = 0x2c;
    pub const BACKSLASH: u32 = 0x31;
    pub const F2: u32 = 0x3b;
    pub const F4: u32 = 0x3d;
    pub const F5: u32 = 0x3e;
    pub const F6: u32 = 0x3f;
    pub const F7: u32 = 0x40;
    pub const F8: u32 = 0x41;
    pub const F10: u32 = 0x43;
    pub const HOME: u32 = 0x4a;
    pub const PAGE_UP: u32 = 0x4b;
    pub const DELETE: u32 = 0x4c;
    pub const END: u32 = 0x4d;
    pub const PAGE_DOWN: u32 = 0x4e;
    pub const RIGHT: u32 = 0x4f;
    pub const LEFT: u32 = 0x50;
    pub const DOWN: u32 = 0x51;
    pub const UP: u32 = 0x52;
    pub const KEYPAD_ENTER: u32 = 0x58;
    pub const LEFT_SYSTEM: u32 = 0xe3;
    pub const RIGHT_SYSTEM: u32 = 0xe7;
}

/// What a key asks the desktop for, whatever window has the focus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    NextWindow,
    PreviousWindow,
    Close,
    Move,
    Resize,
    Maximize,
    Panel,
}

impl Shortcut {
    /// `None` if the key belongs to the window with the focus.
    pub fn of(event: &RawInputEvent) -> Option<Self> {
        if !is_down(event) {
            return None;
        }
        let holds = |modifier| event.modifiers & modifier != 0;
        match event.code {
            usage::LEFT_SYSTEM | usage::RIGHT_SYSTEM => Some(Self::Panel),
            usage::ESCAPE if holds(modifiers::CONTROL) => Some(Self::Panel),
            _ if !holds(modifiers::ALT) || holds(modifiers::CONTROL) => None,
            usage::TAB if holds(modifiers::SHIFT) => Some(Self::PreviousWindow),
            usage::TAB => Some(Self::NextWindow),
            usage::F4 => Some(Self::Close),
            usage::F7 => Some(Self::Move),
            usage::F8 => Some(Self::Resize),
            usage::F10 => Some(Self::Maximize),
            _ => None,
        }
    }
}

/// Whether the key was pressed, or counts again because it is held.
pub fn is_down(event: &RawInputEvent) -> bool {
    let kind = InputKind::from_number(event.kind);
    matches!(kind, Some(InputKind::KeyPressed | InputKind::KeyRepeated))
}

/// The direction of an arrow key.
pub const fn arrow(usage: u32) -> Option<(i32, i32)> {
    match usage {
        usage::LEFT => Some((-1, 0)),
        usage::RIGHT => Some((1, 0)),
        usage::UP => Some((0, -1)),
        usage::DOWN => Some((0, 1)),
        _ => None,
    }
}

pub const fn is_enter(usage: u32) -> bool {
    matches!(usage, usage::ENTER | usage::KEYPAD_ENTER)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: u32, modifiers: u32) -> Option<Shortcut> {
        let kind = InputKind::KeyPressed as u32;
        Shortcut::of(&RawInputEvent { kind, code, modifiers, ..Default::default() })
    }

    #[test]
    fn shortcuts_need_their_modifiers() {
        assert_eq!(press(usage::TAB, modifiers::ALT), Some(Shortcut::NextWindow));
        let both = modifiers::ALT | modifiers::SHIFT;
        assert_eq!(press(usage::TAB, both), Some(Shortcut::PreviousWindow));
        assert_eq!(press(usage::TAB, modifiers::SHIFT), None);
        assert_eq!(press(usage::F4, 0), None);
        assert_eq!(press(usage::F4, modifiers::ALT | modifiers::NUM_LOCK), Some(Shortcut::Close));
        assert_eq!(press(usage::ESCAPE, modifiers::CONTROL), Some(Shortcut::Panel));
        assert_eq!(press(usage::ESCAPE, 0), None);
        assert_eq!(press(usage::LEFT_SYSTEM, modifiers::SYSTEM), Some(Shortcut::Panel));
        let kind = InputKind::KeyReleased as u32;
        let released = RawInputEvent { kind, code: usage::LEFT_SYSTEM, ..Default::default() };
        assert_eq!(Shortcut::of(&released), None);
    }
}
