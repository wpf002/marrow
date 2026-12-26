//! The text of a terminal window.
//!
//! It keeps lines as they were written and only wraps them when they are shown, so nothing is lost
//! when the width changes.

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use terminal::{TAB_WIDTH, output};

/// Rows that can be scrolled back to.
const HISTORY_ROWS: usize = 1000;
/// Output without line ends is cut into lines of this length.
const LONGEST_LINE: usize = 4096;

pub struct Grid {
    columns: usize,
    rows: usize,
    /// Never empty. The cursor is in the last one.
    lines: VecDeque<Vec<u8>>,
    /// Position in the last line.
    cursor: usize,
    /// Rows that the view is above the end.
    scrolled: usize,
}

impl Grid {
    pub fn new(columns: usize, rows: usize) -> Self {
        let lines = VecDeque::from([Vec::new()]);
        Self { columns: columns.max(1), rows: rows.max(1), lines, cursor: 0, scrolled: 0 }
    }

    pub fn resize(&mut self, columns: usize, rows: usize) {
        self.columns = columns.max(1);
        self.rows = rows.max(1);
        self.trim();
    }

    pub fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_byte(byte);
        }
        self.trim();
    }

    fn write_byte(&mut self, byte: u8) {
        let cursor = self.cursor;
        let Some(line) = self.lines.back_mut() else {
            return;
        };
        match byte {
            output::NEW_LINE => self.start_line(),
            b'\r' => self.cursor = 0,
            output::BACK => self.cursor = cursor.saturating_sub(1),
            // The line that is edited fits in one row, unless the window became narrower since.
            output::ERASE_TO_END => line.truncate(cursor),
            b'\t' => {
                self.cursor = (cursor / TAB_WIDTH + 1) * TAB_WIDTH;
                let length = line.len().max(self.cursor);
                line.resize(length, b' ');
            }
            _ => {
                if let Some(old) = line.get_mut(cursor) {
                    *old = byte;
                } else {
                    line.push(byte);
                }
                self.cursor += 1;
                if self.cursor >= LONGEST_LINE {
                    self.start_line();
                }
            }
        }
    }

    fn start_line(&mut self) {
        self.lines.push_back(Vec::new());
        self.cursor = 0;
        if self.lines.len() > HISTORY_ROWS + self.rows {
            self.lines.pop_front();
        }
    }

    /// Rows that a line takes, with one for a cursor behind its end.
    fn rows_of(&self, index: usize) -> usize {
        let length = self.lines.get(index).map_or(0, Vec::len);
        let is_last = index + 1 == self.lines.len();
        let length = if is_last { length.max(self.cursor + 1) } else { length };
        length.div_ceil(self.columns).max(1)
    }

    fn total_rows(&self) -> usize {
        (0..self.lines.len()).map(|index| self.rows_of(index)).sum()
    }

    fn trim(&mut self) {
        let mut total = self.total_rows();
        while total > HISTORY_ROWS + self.rows && self.lines.len() > 1 {
            total -= self.rows_of(0);
            self.lines.pop_front();
        }
        self.scrolled = self.scrolled.min(total.saturating_sub(self.rows));
    }

    /// Moves the view towards older rows, or towards the end if `rows` is negative.
    pub fn scroll(&mut self, rows: isize) {
        let most = self.total_rows().saturating_sub(self.rows);
        self.scrolled = self.scrolled.saturating_add_signed(rows).min(most);
    }

    pub fn scroll_to_end(&mut self) {
        self.scrolled = 0;
    }

    pub fn page(&self) -> isize {
        self.rows.saturating_sub(1).max(1) as isize
    }

    /// The characters in view, row by row with spaces up to the last column, and where the cursor is
    /// if it is in view.
    pub fn view(&self) -> (Vec<u8>, Option<usize>) {
        let mut cells = alloc::vec![b' '; self.columns * self.rows];
        let total = self.total_rows();
        let first = total.saturating_sub(self.rows + self.scrolled);
        let mut row = total;
        let mut cursor = None;
        for index in (0..self.lines.len()).rev() {
            let height = self.rows_of(index);
            row -= height;
            if index + 1 == self.lines.len() {
                let place = ((row + self.cursor / self.columns) as isize - first as isize)
                    * self.columns as isize
                    + (self.cursor % self.columns) as isize;
                cursor = usize::try_from(place).ok().filter(|&place| place < cells.len());
            }
            let line = self.lines.get(index).map_or(&[][..], Vec::as_slice);
            for (part, text) in line.chunks(self.columns).enumerate() {
                let start = (row + part).checked_sub(first).map(|row| row * self.columns);
                let target = start.and_then(|start| cells.get_mut(start..start + text.len()));
                if let Some(target) = target {
                    target.copy_from_slice(text);
                }
            }
            if row <= first {
                break;
            }
        }
        (cells, cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use random::Random;

    fn rows(grid: &Grid) -> Vec<String> {
        let (cells, _) = grid.view();
        let row = |row: &[u8]| String::from_utf8_lossy(row).trim_end().to_owned();
        cells.chunks(grid.columns).map(row).collect()
    }

    #[test]
    fn long_lines_wrap_and_come_back_when_there_is_room() {
        let mut grid = Grid::new(4, 3);
        grid.write(b"abcdefg\nhi");
        assert_eq!(rows(&grid), ["abcd", "efg", "hi"]);
        assert_eq!(grid.view().1, Some(2 * 4 + 2));
        grid.resize(10, 3);
        assert_eq!(rows(&grid), ["abcdefg", "hi", ""]);
        grid.resize(2, 3);
        assert_eq!(rows(&grid), ["g", "hi", ""]);
        grid.resize(4, 3);
        assert_eq!(rows(&grid), ["abcd", "efg", "hi"]);
    }

    #[test]
    fn control_characters_edit_the_line() {
        let mut grid = Grid::new(20, 2);
        grid.write(b"hello\x08\x08\x1b");
        assert_eq!(rows(&grid)[0], "hel");
        grid.write(b"p\x08\x08\x08L\r>\tx\x00");
        assert_eq!(rows(&grid)[0], ">Llp    x\u{0}".trim_end());
        grid.write(&[output::BACK; 50]);
        assert_eq!(grid.view().1, Some(0));
        let mut wrapped = Grid::new(3, 3);
        wrapped.write(b"abcdef\x08\x08\x08\x08\x08\x1b");
        assert_eq!(rows(&wrapped), ["a", "", ""]);
    }

    #[test]
    fn the_view_scrolls_through_the_last_thousand_rows() {
        let mut grid = Grid::new(20, 5);
        for number in 0..3000 {
            grid.write(format!("{number}\n").as_bytes());
        }
        assert_eq!(rows(&grid), ["2996", "2997", "2998", "2999", ""]);
        grid.scroll(1);
        assert_eq!(rows(&grid)[4], "2999");
        assert_eq!(grid.view().1, None);
        grid.scroll(isize::MAX);
        assert_eq!(rows(&grid)[0], "1996");
        grid.scroll_to_end();
        assert_eq!(rows(&grid)[3], "2999");
    }

    #[test]
    fn any_output_keeps_the_memory_bounded() {
        let mut random = Random::new(5);
        let mut grid = Grid::new(80, 25);
        for _ in 0..2000 {
            let bytes: Vec<u8> = (0..random.below(400)).map(|_| random.below(40) as u8).collect();
            grid.write(&bytes);
            if random.below(10) == 0 {
                grid.resize(random.below(200) as usize, random.below(60) as usize);
            }
            grid.scroll(random.below(100) as isize - 50);
            let (cells, cursor) = grid.view();
            assert_eq!(cells.len(), grid.columns * grid.rows);
            assert!(cursor.is_none_or(|cursor| cursor < cells.len()));
        }
        grid.write(&[b'x'; 5_000_000]);
        assert!(grid.lines.iter().map(Vec::len).sum::<usize>() < 2 * 1300 * 200);
    }
}
