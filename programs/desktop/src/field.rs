//! A line of text that the user writes.

use alloc::vec::Vec;
use graphics::palette::{CONTROL_BORDER, FIELD, INK, MARROW};
use graphics::{Canvas, Rectangle, Scale, TextStyle};
use windows::keys::usage;

const PADDING: i32 = 8;
const CURSOR_WIDTH: i32 = 2;

/// Printable ASCII with a cursor.
pub struct Field {
    /// Has room for the longest text from the start, so no copy of a password is left behind.
    text: Vec<u8>,
    longest: usize,
    cursor: usize,
    is_secret: bool,
}

impl Field {
    pub fn new(text: &str, longest: usize) -> Self {
        let mut field =
            Self { text: Vec::with_capacity(longest), longest, cursor: 0, is_secret: false };
        text.bytes().for_each(|character| field.insert(character));
        field
    }

    /// Shows dots, and clears its memory when it is dropped.
    pub fn secret(longest: usize) -> Self {
        let mut field = Self::new("", longest);
        field.is_secret = true;
        field
    }

    pub fn text(&self) -> &str {
        core::str::from_utf8(&self.text).unwrap_or_default()
    }

    fn insert(&mut self, character: u8) {
        if matches!(character, b' '..=b'~') && self.text.len() < self.longest {
            self.text.insert(self.cursor, character);
            self.cursor += 1;
        }
    }

    /// Returns whether the key means something here.
    pub fn press(&mut self, key: u32, character: u8) -> bool {
        match key {
            usage::LEFT => self.cursor = self.cursor.saturating_sub(1),
            usage::RIGHT => self.cursor = (self.cursor + 1).min(self.text.len()),
            usage::HOME => self.cursor = 0,
            usage::END => self.cursor = self.text.len(),
            usage::BACKSPACE if self.cursor > 0 => {
                self.cursor -= 1;
                self.text.remove(self.cursor);
            }
            usage::DELETE if self.cursor < self.text.len() => {
                self.text.remove(self.cursor);
            }
            _ if character != 0 => self.insert(character),
            _ => return false,
        }
        true
    }

    /// Overwrites the text, also what was deleted.
    pub fn wipe(&mut self) {
        self.text.resize(self.longest, 0);
        for byte in &mut self.text {
            // SAFETY: the reference is valid. A volatile write stays, although nobody reads it.
            unsafe { core::ptr::write_volatile(byte, 0) };
        }
        self.text.clear();
        self.cursor = 0;
    }

    pub fn draw(&self, canvas: &Canvas, area: Rectangle, scale: Scale, has_focus: bool) {
        canvas.fill(area, FIELD);
        canvas.border(area, scale.of(1), CONTROL_BORDER);
        let style = TextStyle::plain(scale);
        let inner = area
            .inset(scale.of(PADDING))
            .centered(area.width() - 2 * scale.of(PADDING), style.height());
        let canvas = canvas.clipped(inner);
        let cells = usize::try_from(inner.width() / style.cell_width()).unwrap_or_default();
        // The cursor is always in view.
        let first = (self.cursor + 1).saturating_sub(cells);
        let mut x = inner.x();
        for (index, &character) in self.text.iter().enumerate().skip(first).take(cells + 1) {
            if index == self.cursor && has_focus {
                draw_cursor(&canvas, x, inner, scale);
            }
            if self.is_secret {
                draw_dot(&canvas, x, inner, scale);
            } else {
                canvas.character(x, inner.y(), character, style, INK);
            }
            x += style.cell_width();
        }
        if self.cursor == self.text.len() && has_focus {
            draw_cursor(&canvas, x, inner, scale);
        }
    }
}

impl Drop for Field {
    fn drop(&mut self) {
        if self.is_secret {
            self.wipe();
        }
    }
}

fn draw_cursor(canvas: &Canvas, x: i32, area: Rectangle, scale: Scale) {
    let cursor = Rectangle::new(x, area.y(), scale.of(CURSOR_WIDTH), area.height());
    canvas.fill(cursor, MARROW);
}

fn draw_dot(canvas: &Canvas, x: i32, area: Rectangle, scale: Scale) {
    let cell = Rectangle::new(x, area.y(), TextStyle::plain(scale).cell_width(), area.height());
    canvas.fill(cell.centered(scale.of(4), scale.of(4)), INK);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_edit_the_text_at_the_cursor() {
        let mut field = Field::new("bc", 4);
        assert!(field.press(usage::HOME, 0));
        assert!(field.press(0x04, b'a'));
        assert_eq!(field.text(), "abc");
        field.press(usage::DELETE, 0);
        assert_eq!(field.text(), "ac");
        field.press(usage::END, 0);
        field.press(usage::BACKSPACE, 0);
        assert_eq!(field.text(), "a");
        for _ in 0..9 {
            field.press(0x04, b'x');
        }
        assert_eq!(field.text(), "axxx");
        assert!(!field.press(usage::TAB, 0));
        field.press(0x04, 7);
        assert_eq!(field.text(), "axxx");
    }

    #[test]
    fn wiping_clears_deleted_characters_too() {
        let mut field = Field::secret(8);
        for character in *b"password" {
            field.press(0x04, character);
        }
        let start = field.text.as_ptr();
        field.press(usage::BACKSPACE, 0);
        field.wipe();
        assert_eq!((field.text(), field.text.as_ptr()), ("", start));
        // SAFETY: the vector still owns eight bytes there, all of which were written.
        assert_eq!(unsafe { core::slice::from_raw_parts(start, 8) }, [0; 8]);
    }
}
