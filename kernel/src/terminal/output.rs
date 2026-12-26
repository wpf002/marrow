//! What waits to be shown.

use abi::limits::TERMINAL_COLUMNS;
use terminal::TAB_WIDTH;
use terminal::output::{BACK, NEW_LINE};

const CAPACITY: usize = 8 * 1024;
/// Bytes that a program hands over at a time.
pub const WRITTEN_BYTES: usize = 256;
/// Room that only the line editor and the kernel use, so that a program can't keep the user from
/// seeing what they type.
const ECHO_RESERVE: usize = 3 * ECHO_BYTES;
/// The most that one key makes the editor send: three times across the widest row, and a bit.
const ECHO_BYTES: usize = 3 * *TERMINAL_COLUMNS.end() as usize + 16;

/// A ring of printable ASCII, tabs and the bytes in [`terminal::output`].
pub struct OutputBuffer {
    bytes: [u8; CAPACITY],
    start: usize,
    length: usize,
    /// Where the cursor is after everything in the buffer.
    column: usize,
    /// Where the cursor was after everything that has left the buffer.
    shown_column: usize,
    /// Bytes that still belong to a character for which a replacement was shown.
    continuation_bytes: u8,
}

impl Default for OutputBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl OutputBuffer {
    pub const fn new() -> Self {
        Self {
            bytes: [0; CAPACITY],
            start: 0,
            length: 0,
            column: 0,
            shown_column: 0,
            continuation_bytes: 0,
        }
    }

    pub fn column(&self) -> usize {
        self.column
    }

    pub fn len(&self) -> usize {
        self.length
    }

    pub fn is_empty(&self) -> bool {
        self.length == 0
    }

    /// Whether [`Self::push_text`] takes the longest text that a program hands over at a time.
    pub fn has_room_for_text(&self) -> bool {
        self.length + WRITTEN_BYTES <= CAPACITY - ECHO_RESERVE
    }

    /// Whether the editor can take another key.
    pub fn has_room_for_echo(&self) -> bool {
        CAPACITY - self.length >= ECHO_BYTES
    }

    /// Adds text from a program, all of it or nothing. Characters that a terminal could take for a
    /// command, or that the font doesn't have, are replaced.
    pub fn push_text(&mut self, text: &[u8]) -> bool {
        if text.len() > (CAPACITY - ECHO_RESERVE).saturating_sub(self.length) {
            return false;
        }
        for &byte in text {
            if let Some(byte) = self.printable(byte) {
                self.push(byte);
            }
        }
        true
    }

    /// What is shown for a byte. A character outside ASCII gets one replacement for all its bytes.
    fn printable(&mut self, byte: u8) -> Option<u8> {
        const REPLACEMENT: u8 = b'?';
        let expected = core::mem::take(&mut self.continuation_bytes);
        match byte {
            b' '..=b'~' | b'\n' | b'\t' => return Some(byte),
            0x80..=0xbf if expected > 0 => {
                self.continuation_bytes = expected - 1;
                return None;
            }
            0xc0..=0xdf => self.continuation_bytes = 1,
            0xe0..=0xef => self.continuation_bytes = 2,
            0xf0..=0xf7 => self.continuation_bytes = 3,
            _ => {}
        }
        Some(REPLACEMENT)
    }

    fn push(&mut self, byte: u8) {
        if self.length == CAPACITY {
            return;
        }
        self.bytes[(self.start + self.length) % CAPACITY] = byte;
        self.length += 1;
        self.column = column_after(self.column, byte);
    }

    /// Takes the oldest bytes, but nothing after the end of a line, because that can make the whole
    /// screen scroll. Returns their number.
    pub fn take(&mut self, part: &mut [u8]) -> usize {
        let mut count = 0;
        while count < part.len() && self.length > 0 {
            let byte = self.bytes[self.start];
            part[count] = byte;
            count += 1;
            self.start = (self.start + 1) % CAPACITY;
            self.length -= 1;
            self.shown_column = column_after(self.shown_column, byte);
            if byte == NEW_LINE {
                break;
            }
        }
        count
    }

    /// Drops everything that hasn't been shown.
    pub fn clear(&mut self) {
        self.length = 0;
        self.column = self.shown_column;
        self.continuation_bytes = 0;
    }
}

/// For the line editor. Drops what doesn't fit.
impl Extend<u8> for OutputBuffer {
    fn extend<Bytes: IntoIterator<Item = u8>>(&mut self, bytes: Bytes) {
        bytes.into_iter().for_each(|byte| self.push(byte));
    }
}

fn column_after(column: usize, byte: u8) -> usize {
    match byte {
        NEW_LINE => 0,
        BACK => column.saturating_sub(1),
        b'\t' => (column / TAB_WIDTH + 1) * TAB_WIDTH,
        b' '..=b'~' => column + 1,
        _ => column,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn taken(buffer: &mut OutputBuffer, limit: usize) -> Vec<u8> {
        let mut part = vec![0; limit];
        let count = buffer.take(&mut part);
        part.truncate(count);
        part
    }

    #[test]
    fn programs_can_send_no_control_characters() {
        let mut buffer = OutputBuffer::new();
        assert!(buffer.push_text(b"a\x1b[2J\x08\r\x7f\0\tb"));
        assert_eq!(taken(&mut buffer, 99), b"a?[2J????\tb");
    }

    #[test]
    fn a_character_outside_ascii_gets_one_replacement() {
        let mut buffer = OutputBuffer::new();
        for part in "\u{e9}x\u{20ac}\u{1f600}".as_bytes().chunks(2) {
            assert!(buffer.push_text(part));
        }
        assert!(buffer.push_text(b"\x80\xe2a\xff\x80\xc3\n\x80"));
        assert_eq!(taken(&mut buffer, 99), b"?x????a???\n");
        assert_eq!(taken(&mut buffer, 99), b"?");
    }

    #[test]
    fn lines_leave_one_at_a_time_and_in_order() {
        let mut buffer = OutputBuffer::new();
        let mut expected = Vec::new();
        let mut shown = Vec::new();
        for number in 0..3000 {
            let line = format!("line {number}\n");
            assert!(buffer.push_text(line.as_bytes()));
            expected.extend(line.bytes());
            if number % 3 == 2 {
                for _ in 0..3 {
                    let part = taken(&mut buffer, 99);
                    assert_eq!(part.iter().filter(|&&byte| byte == NEW_LINE).count(), 1);
                    shown.extend(part);
                }
            }
        }
        assert_eq!(shown, expected);
        assert_eq!(taken(&mut buffer, 99), b"");
    }

    #[test]
    fn a_full_buffer_still_has_room_for_the_editor() {
        let mut buffer = OutputBuffer::new();
        while buffer.push_text(&[b'x'; 100]) {}
        assert!(!buffer.push_text(&[b'x'; 100]), "a text goes in completely or not at all");
        for _ in 0..3 {
            assert!(buffer.has_room_for_echo());
            buffer.extend([b'e'; ECHO_BYTES]);
        }
        buffer.extend([b'e'; CAPACITY]);
        assert!(!buffer.has_room_for_echo());
        assert_eq!(buffer.length, CAPACITY);
        taken(&mut buffer, ECHO_BYTES);
        assert!(buffer.has_room_for_echo() && !buffer.push_text(b"x"));
    }

    #[test]
    fn the_column_is_that_of_the_last_byte_that_was_not_dropped() {
        let mut buffer = OutputBuffer::new();
        assert!(buffer.push_text(b"ab\tc"));
        assert_eq!(buffer.column(), 9);
        buffer.extend([BACK, BACK]);
        assert_eq!(buffer.column(), 7);
        taken(&mut buffer, 2);
        buffer.clear();
        assert_eq!((buffer.column(), buffer.length), (2, 0));
        assert!(buffer.push_text(b"x\n"));
        assert_eq!(buffer.column(), 0);
        buffer.extend([BACK]);
        assert_eq!(buffer.column(), 0);
    }
}
