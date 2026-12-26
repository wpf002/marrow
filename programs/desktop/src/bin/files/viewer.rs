//! Shows a text file.

use abi::Error;
use alloc::string::String;
use alloc::vec::Vec;
use desktop::controls::PADDING;
use desktop::list::List;
use graphics::palette::{FIELD, INK};
use graphics::{Canvas, Rectangle, Scale, TextStyle};
use user::filesystem::open_to_read;
use user::message;

/// Larger files aren't shown.
const LARGEST: u64 = 128 * 1024;
const TAB_WIDTH: usize = 8;

pub struct Viewer {
    /// Without tabs.
    text: String,
    /// Where each row begins and ends in the text. One list for all rows, because the heap is small.
    rows: Vec<(u32, u32)>,
    list: List,
    columns: usize,
}

impl Viewer {
    /// Fails with what to tell the user.
    pub fn open(path: &str) -> Result<Self, String> {
        let describe = |error: Error| String::from(message::describe(error));
        let file = open_to_read(path).map_err(describe)?;
        let size = file.status().map_err(describe)?.size;
        if size > LARGEST {
            return Err("Larger than 128 KiB, too large to show".into());
        }
        let mut bytes = alloc::vec![0; usize::try_from(size).unwrap_or_default()];
        let length = file.read_all(&mut bytes).map_err(describe)?;
        let text = expand(&bytes[..length]).ok_or("Not a text file")?;
        Ok(Self { text, rows: Vec::new(), list: List::default(), columns: 0 })
    }

    /// Must be called when the size has changed.
    pub fn resize(&mut self, area: Rectangle, scale: Scale) {
        let style = TextStyle::plain(scale);
        let width = area.width() - 2 * scale.of(PADDING);
        let columns = usize::try_from(width / style.cell_width()).unwrap_or(1).max(1);
        if columns != self.columns {
            self.columns = columns;
            self.rows.clear();
            let mut start = 0;
            for line in self.text.lines() {
                for row in 0..line.len().div_ceil(columns).max(1) {
                    let end = ((row + 1) * columns).min(line.len());
                    // The text is far smaller than 4 GiB.
                    self.rows.push(((start + row * columns) as u32, (start + end) as u32));
                }
                start += line.len() + 1;
            }
        }
        let visible = usize::try_from(area.height() / style.height()).unwrap_or(1);
        self.list.resize(self.rows.len(), visible);
    }

    pub fn press(&mut self, key: u32) {
        use windows::keys::usage;
        match key {
            usage::UP => self.scroll(-1),
            usage::DOWN => self.scroll(1),
            _ => {
                // The view follows at once, because no row is marked.
                self.list.press(key);
            }
        }
    }

    pub fn scroll(&mut self, rows: isize) {
        self.list.scroll(rows);
        self.list.selected = self.list.first;
    }

    pub fn draw(&self, canvas: &Canvas, area: Rectangle, scale: Scale) {
        canvas.fill(area, FIELD);
        let canvas = canvas.clipped(area);
        let style = TextStyle::plain(scale);
        let mut y = area.y();
        for &(start, end) in self.rows.iter().skip(self.list.first) {
            if y >= area.bottom() {
                break;
            }
            let text = self.text.get(start as usize..end as usize).unwrap_or_default();
            canvas.text(area.x() + scale.of(PADDING), y, text, style, INK);
            y += style.height();
        }
    }
}

/// Replaces tabs by spaces. `None` if there is anything but printable ASCII, tabs and line ends.
fn expand(bytes: &[u8]) -> Option<String> {
    let mut text = String::with_capacity(bytes.len());
    let mut column = 0;
    for &byte in bytes {
        let width = if byte == b'\t' { TAB_WIDTH - column % TAB_WIDTH } else { 1 };
        match byte {
            b'\r' => continue,
            b'\t' => text.extend(core::iter::repeat_n(' ', width)),
            b'\n' | b' '..=b'~' => text.push(char::from(byte)),
            _ => return None,
        }
        column = if byte == b'\n' { 0 } else { column + width };
    }
    Some(text)
}
