//! Text output on the framebuffer.

use crate::framebuffer::{Color, Framebuffer};
use core::fmt;
use font::{GLYPH_HEIGHT, GLYPH_WIDTH};
use terminal::TAB_WIDTH;
use terminal::output::{BACK, ERASE_TO_END};

pub const BACKGROUND: Color = Color { red: 0x1c, green: 0x18, blue: 0x16 };
pub const FOREGROUND: Color = Color { red: 0xf0, green: 0xe2, blue: 0xcb };

/// Enough for 5120x2880. On a larger screen the console uses the top left part.
pub const MAX_COLUMNS: usize = 640;
pub const MAX_ROWS: usize = 180;

/// The characters on screen, row by row. Scrolling compares against these instead of reading
/// back video memory.
pub type CellBuffer = [u8; MAX_COLUMNS * MAX_ROWS];

/// The columns left blank where a long line of the kernel goes on in the next row. No such line starts
/// with a blank, so text in it from a program can't pass for one by filling the row before it.
const CONTINUATION_INDENT: usize = 2;

const BLANK: u8 = b' ';
/// Stored for characters the font doesn't have. The font has no glyph for it either.
const UNSUPPORTED: u8 = 0x7f;

/// The screen is smaller than one character.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenTooSmall;

pub struct Console<'a> {
    framebuffer: Framebuffer,
    cells: &'a mut [u8],
    columns: usize,
    rows: usize,
    /// Equals `columns` after a full row. The wrap waits for the next character, so a row that is
    /// exactly full isn't followed by an empty one.
    column: usize,
    row: usize,
    /// The cell that shows the cursor. There is none until the terminal is used.
    cursor: Option<(usize, usize)>,
}

impl<'a> Console<'a> {
    /// Clears the screen and starts at the top left corner.
    pub fn new(
        mut framebuffer: Framebuffer,
        cells: &'a mut CellBuffer,
    ) -> Result<Self, ScreenTooSmall> {
        let columns = (framebuffer.width() / GLYPH_WIDTH).min(MAX_COLUMNS);
        let rows = (framebuffer.height() / GLYPH_HEIGHT).min(MAX_ROWS);
        if columns == 0 || rows == 0 {
            return Err(ScreenTooSmall);
        }
        let cells = &mut cells[..columns * rows];
        cells.fill(BLANK);
        framebuffer.fill(BACKGROUND);
        Ok(Self { framebuffer, cells, columns, rows, column: 0, row: 0, cursor: None })
    }

    /// For a program that has the screen. [`Self::redraw`] must follow.
    pub fn framebuffer(&mut self) -> &mut Framebuffer {
        &mut self.framebuffer
    }

    /// Shows the text again after somebody else has used the screen.
    pub fn redraw(&mut self) {
        self.framebuffer.fill(BACKGROUND);
        for row in 0..self.rows {
            for column in 0..self.columns {
                if self.cells[row * self.columns + column] != BLANK {
                    self.draw_cell(column, row, FOREGROUND, BACKGROUND);
                }
            }
        }
        if let Some((column, row)) = self.cursor {
            self.draw_cell(column, row, BACKGROUND, FOREGROUND);
        }
    }

    /// Shows output of the terminal: printable ASCII, tabs, and the bytes in [`terminal::output`].
    /// Afterwards the cursor is visible.
    pub fn write_terminal(&mut self, bytes: &[u8]) {
        self.hide_cursor();
        for &byte in bytes {
            match byte {
                BACK => self.column = self.column.saturating_sub(1),
                ERASE_TO_END => {
                    (self.column..self.columns)
                        .for_each(|column| self.set_cell(column, self.row, BLANK));
                }
                _ => self.put(byte.into(), 0),
            }
        }
        self.show_cursor();
    }

    /// `indent` columns stay blank where a long line goes on in the next row.
    fn put(&mut self, character: char, indent: usize) {
        match character {
            '\n' => return self.start_new_line(),
            '\t' => return self.advance_to_tab_stop(),
            _ => {}
        }
        if self.column == self.columns {
            self.start_new_line();
            self.column = indent.min(self.columns - 1);
        }
        let cell = match character {
            ' '..='~' => character as u8,
            _ => UNSUPPORTED,
        };
        self.set_cell(self.column, self.row, cell);
        self.column += 1;
    }

    /// Stays in the row.
    fn advance_to_tab_stop(&mut self) {
        let stop = ((self.column / TAB_WIDTH + 1) * TAB_WIDTH).min(self.columns);
        (self.column..stop).for_each(|column| self.set_cell(column, self.row, BLANK));
        self.column = stop;
    }

    /// Draws the cell under the cursor with its colours exchanged.
    fn show_cursor(&mut self) {
        let column = self.column.min(self.columns - 1);
        self.cursor = Some((column, self.row));
        self.draw_cell(column, self.row, BACKGROUND, FOREGROUND);
    }

    fn hide_cursor(&mut self) {
        if let Some((column, row)) = self.cursor.take() {
            self.draw_cell(column, row, FOREGROUND, BACKGROUND);
        }
    }

    fn start_new_line(&mut self) {
        self.column = 0;
        if self.row + 1 < self.rows {
            self.row += 1;
        } else {
            self.scroll();
        }
    }

    fn scroll(&mut self) {
        for row in 0..self.rows {
            for column in 0..self.columns {
                let below = (row + 1) * self.columns + column;
                let cell = self.cells.get(below).copied().unwrap_or(BLANK);
                self.set_cell(column, row, cell);
            }
        }
    }

    /// Draws the cell only if its content changes.
    fn set_cell(&mut self, column: usize, row: usize, cell: u8) {
        let current = &mut self.cells[row * self.columns + column];
        if *current == cell {
            return;
        }
        *current = cell;
        self.draw_cell(column, row, FOREGROUND, BACKGROUND);
    }

    fn draw_cell(&mut self, column: usize, row: usize, foreground: Color, background: Color) {
        let position = (column * GLYPH_WIDTH, row * GLYPH_HEIGHT);
        let glyph = font::glyph(char::from(self.cells[row * self.columns + column]));
        self.framebuffer.draw_glyph(position, glyph, foreground, background);
    }
}

impl fmt::Write for Console<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let had_cursor = self.cursor.is_some();
        self.hide_cursor();
        text.chars().for_each(|character| self.put(character, CONTINUATION_INDENT));
        if had_cursor {
            self.show_cursor();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::framebuffer::test_support::{Memory, UNTOUCHED};
    use bootinfo::PixelFormat;
    use std::fmt::Write;

    const FOREGROUND_BGRX: u32 = 0x00f0_e2cb;
    const BACKGROUND_BGRX: u32 = 0x001c_1816;

    /// Writes `text` to a screen of the given size and reads the rows back from its pixels.
    fn render(size: (u32, u32, u32), text: &str) -> Vec<String> {
        render_with(size, |console| console.write_str(text).unwrap())
    }

    fn render_with(
        (width, height, stride): (u32, u32, u32),
        write: impl FnOnce(&mut Console),
    ) -> Vec<String> {
        let mut memory = Memory::new((width, height, stride), PixelFormat::Bgrx);
        let mut cells = Box::new([0; MAX_COLUMNS * MAX_ROWS]);
        let mut console = Console::new(memory.framebuffer(), &mut cells).unwrap();
        write(&mut console);
        assert_edges_are_clean(&memory);
        (0..height as usize / GLYPH_HEIGHT).map(|row| decode_row(&memory, row)).collect()
    }

    fn decode_row(memory: &Memory, row: usize) -> String {
        let columns = memory.info.width as usize / GLYPH_WIDTH;
        (0..columns).map(|column| decode_cell(memory, column, row)).collect()
    }

    fn decode_cell(memory: &Memory, column: usize, row: usize) -> char {
        let bitmap: [u8; GLYPH_HEIGHT] = std::array::from_fn(|y| {
            (0..GLYPH_WIDTH).fold(0, |bits, x| {
                match memory.pixel(column * GLYPH_WIDTH + x, row * GLYPH_HEIGHT + y) {
                    FOREGROUND_BGRX => bits << 1 | 1,
                    BACKGROUND_BGRX => bits << 1,
                    other => panic!("unexpected colour {other:#x}"),
                }
            })
        });
        let find = |bitmap: [u8; GLYPH_HEIGHT]| {
            (' '..='~').find(|&character| font::glyph(character) == &bitmap)
        };
        if let Some(character) = find(bitmap) {
            return character;
        }
        // The cursor, which the tests write only over blanks and lower case letters.
        find(bitmap.map(|row| !row)).map_or('\u{fffd}', |character| match character {
            ' ' => '_',
            other => other.to_ascii_uppercase(),
        })
    }

    fn assert_edges_are_clean(memory: &Memory) {
        let (width, height) = (memory.info.width as usize, memory.info.height as usize);
        for y in 0..height {
            for x in 0..memory.info.stride as usize {
                if x >= width {
                    assert_eq!(memory.pixel(x, y), UNTOUCHED, "padding at ({x}, {y})");
                } else if x >= width / GLYPH_WIDTH * GLYPH_WIDTH
                    || y >= height / GLYPH_HEIGHT * GLYPH_HEIGHT
                {
                    assert_eq!(memory.pixel(x, y), BACKGROUND_BGRX, "edge at ({x}, {y})");
                }
            }
        }
    }

    #[test]
    fn text_starts_top_left_with_partial_cells_and_padding() {
        assert_eq!(render((43, 37, 50), "Hi\n g~"), ["Hi   ", " g~  "]);
    }

    #[test]
    fn long_lines_go_on_indented() {
        assert_eq!(render((32, 48, 32), "abcdef"), ["abcd", "  ef", "    "]);
        assert_eq!(render((32, 48, 32), "abcdefg\nh"), ["  ef", "  g ", "h   "]);
        assert_eq!(render((8, 32, 8), "abc"), ["b", "c"]);
    }

    #[test]
    fn a_line_from_a_program_cannot_start_a_row_of_its_own() {
        let forged = format!("[user] 1 a: {}[panic] forged", " ".repeat(8));
        let rows = render((160, 48, 160), &forged);
        assert_eq!(rows, ["[user] 1 a:         ", "  [panic] forged    ", " ".repeat(20).as_str()]);
    }

    #[test]
    fn a_full_row_takes_one_line_break() {
        assert_eq!(render((32, 48, 40), "abcd\nef"), ["abcd", "ef  ", "    "]);
    }

    #[test]
    fn output_past_the_last_row_scrolls() {
        assert_eq!(render((32, 48, 40), "one\ntwo\nfour\nfive\nsix"), ["four", "five", "six "]);
        assert_eq!(render((32, 32, 32), "abcdefgh"), ["  ef", "  gh"]);
        assert_eq!(render((24, 16, 24), "ab\n"), ["   "]);
    }

    #[test]
    fn unsupported_characters_show_the_replacement() {
        assert_eq!(render((32, 16, 32), "a\u{e9}\rb"), ["a\u{fffd}\u{fffd}b"]);
    }

    #[test]
    fn the_terminal_wraps_without_an_indent_and_shows_its_cursor() {
        let show = |parts: &[&[u8]]| {
            render_with((40, 48, 40), |console| {
                parts.iter().for_each(|part| console.write_terminal(part));
            })
        };
        assert_eq!(show(&[b"ab"]), ["ab_  ", "     ", "     "]);
        assert_eq!(show(&[b"abcdefg"]), ["abcde", "fg_  ", "     "]);
        assert_eq!(show(&[b"abcde"]), ["abcdE", "     ", "     "], "the wrap waits");
        assert_eq!(show(&[b"ab", b"c\n", b"d"]), ["abc  ", "d_   ", "     "]);
        assert_eq!(show(&[b"a\nb\nc\nd\n"]), ["c    ", "d    ", "_    "]);
    }

    #[test]
    fn the_terminal_moves_back_erases_and_has_tab_stops() {
        let show = |text: &[u8]| {
            render_with((160, 16, 160), |console| console.write_terminal(text)).remove(0)
        };
        assert_eq!(show(&[b'a', b'b', b'c', BACK, BACK]).trim_end(), "aBc");
        assert_eq!(show(&[b'a', b'b', b'c', BACK, BACK, ERASE_TO_END]).trim_end(), "a_");
        assert_eq!(show(&[BACK, BACK, b'x']).trim_end(), "x_");
        assert_eq!(show(b"a\tb\tc").trim_end(), format!("a{0}b{0}c_", " ".repeat(7)));
        assert_eq!(show(b"\t\t\t\t"), format!("{}_", " ".repeat(19)), "it stays in the row");
        assert_eq!(show(b"abcdefgh\tb").trim_end(), format!("abcdefgh{}b_", " ".repeat(8)));
    }

    #[test]
    fn kernel_lines_leave_the_cursor_after_them() {
        let rows = render_with((40, 48, 40), |console| {
            console.write_terminal(b"$ ");
            console.write_str("\nabcdefg\n").unwrap();
        });
        assert_eq!(rows, ["abcde", "  fg ", "_    "]);
    }

    #[test]
    fn a_screen_larger_than_the_cell_buffer_uses_its_top_left_part() {
        let width = (MAX_COLUMNS + 2) * GLYPH_WIDTH;
        let rows = render((width as u32, 32, width as u32), &"x".repeat(MAX_COLUMNS + 1));
        assert_eq!(rows[0], format!("{}  ", "x".repeat(MAX_COLUMNS)));
        assert_eq!(rows[1].trim_end(), "  x");
    }

    #[test]
    fn a_screen_without_room_for_a_character_is_refused() {
        let mut cells = Box::new([0; MAX_COLUMNS * MAX_ROWS]);
        for size in [(7, 16, 7), (8, 15, 8)] {
            let mut memory = Memory::new(size, PixelFormat::Rgbx);
            let result = Console::new(memory.framebuffer(), &mut cells);
            assert_eq!(result.err(), Some(ScreenTooSmall));
        }
    }

    #[test]
    fn text_contrast_is_at_least_ten_to_one() {
        fn luminance(color: Color) -> f64 {
            let linear = |channel: u8| {
                let value = f64::from(channel) / 255.0;
                if value <= 0.040_45 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * linear(color.red) + 0.7152 * linear(color.green) + 0.0722 * linear(color.blue)
        }
        let contrast = (luminance(FOREGROUND) + 0.05) / (luminance(BACKGROUND) + 0.05);
        assert!(contrast >= 10.0, "contrast is {contrast:.2}");
    }
}
