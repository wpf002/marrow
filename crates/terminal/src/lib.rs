//! The part of a terminal that needs no hardware: what bytes from a serial line mean as keys, the
//! line that the user edits, and the lines typed before.
#![cfg_attr(not(test), no_std)]

mod decoder;
mod editor;
mod history;

pub use decoder::Decoder;
pub use editor::{Edit, LineEditor};
pub use history::History;

/// Characters in a line, without its end.
pub const LINE_BYTES: usize = 1024;
/// Columns that the terminal of the user has at least.
pub const COLUMNS: usize = 80;
/// The cursor stops at every multiple of this.
pub const TAB_WIDTH: usize = 8;

/// What the editor sends besides printable ASCII. Both a serial terminal and the console can show it.
pub mod output {
    /// Moves the cursor one column to the left.
    pub const BACK: u8 = 0x08;
    pub const NEW_LINE: u8 = b'\n';
    /// Clears the row from the cursor on. A serial terminal needs a longer sequence for this.
    pub const ERASE_TO_END: u8 = 0x1b;
}

/// A key that means something to a terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// Printable ASCII.
    Character(u8),
    Enter,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    /// Ctrl+U: deletes what is before the cursor.
    DeleteToStart,
    /// Ctrl+K: deletes what is at the cursor and after it.
    DeleteToEnd,
    /// Ctrl+D
    EndOfInput,
    /// Ctrl+C
    Interrupt,
    /// Ctrl+\
    InterruptAll,
}

impl Key {
    /// The key for a printable character or for the control character that a terminal sends.
    pub fn from_ascii(byte: u8) -> Option<Self> {
        const fn control(letter: u8) -> u8 {
            letter & 0x1f
        }
        const BACKSPACE: u8 = control(b'H');
        const DELETE_CHARACTER: u8 = 0x7f;
        Some(match byte {
            b' '..=b'~' => Self::Character(byte),
            b'\r' | b'\n' => Self::Enter,
            BACKSPACE | DELETE_CHARACTER => Self::Backspace,
            _ if byte == control(b'A') => Self::Home,
            _ if byte == control(b'E') => Self::End,
            _ if byte == control(b'U') => Self::DeleteToStart,
            _ if byte == control(b'K') => Self::DeleteToEnd,
            _ if byte == control(b'D') => Self::EndOfInput,
            _ if byte == control(b'C') => Self::Interrupt,
            _ if byte == control(b'\\') => Self::InterruptAll,
            _ => return None,
        })
    }
}
