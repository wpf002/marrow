//! Pixels in memory that this or another program shares.

use crate::{Color, Rectangle, Scale};
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
use font::{GLYPH_HEIGHT, GLYPH_WIDTH, glyph};

/// Stands for the end of a text that is too long.
const CUT_OFF: &str = "..";

/// How text is drawn. A bold glyph is drawn twice, one pixel apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextStyle {
    pixels: i32,
    is_bold: bool,
}

impl TextStyle {
    pub const fn plain(scale: Scale) -> Self {
        Self { pixels: scale.number() as i32, is_bold: false }
    }

    pub const fn bold(scale: Scale) -> Self {
        Self { is_bold: true, ..Self::plain(scale) }
    }

    /// Twice as large as other text.
    pub const fn heading(scale: Scale) -> Self {
        Self { pixels: 2 * scale.number() as i32, is_bold: false }
    }

    pub const fn cell_width(self) -> i32 {
        GLYPH_WIDTH as i32 * self.pixels
    }

    pub const fn height(self) -> i32 {
        GLYPH_HEIGHT as i32 * self.pixels
    }

    /// Every byte takes one cell.
    pub fn width(self, text: &str) -> i32 {
        i32::try_from(text.len()).unwrap_or(i32::MAX).saturating_mul(self.cell_width())
    }
}

/// Lets a canvas draw into pixels that belong to this program alone.
pub fn as_pixels(pixels: &mut [u32]) -> &[AtomicU32] {
    // SAFETY: both types have the same size and alignment, and the exclusive borrow lasts as long as
    // the result.
    unsafe { core::slice::from_raw_parts(pixels.as_mut_ptr().cast(), pixels.len()) }
}

/// Rows of pixels. Another program can read or change them at any time, so every access is atomic and
/// every value is valid. Nothing outside the clip is drawn.
#[derive(Clone, Copy)]
pub struct Canvas<'a> {
    pixels: &'a [AtomicU32],
    /// Pixels from one row to the next.
    stride: usize,
    bounds: Rectangle,
    clip: Rectangle,
}

impl<'a> Canvas<'a> {
    /// `None` if there are too few pixels, or the rows would overlap.
    pub fn new(pixels: &'a [AtomicU32], width: i32, height: i32, stride: usize) -> Option<Self> {
        let (columns, rows) = (usize::try_from(width).ok()?, usize::try_from(height).ok()?);
        if columns > stride || stride.checked_mul(rows)? > pixels.len() {
            return None;
        }
        let bounds = Rectangle::new(0, 0, width, height);
        Some(Self { pixels, stride, bounds, clip: bounds })
    }

    pub fn bounds(&self) -> Rectangle {
        self.bounds
    }

    pub fn clip(&self) -> Rectangle {
        self.clip
    }

    /// The same pixels, but only those in `area` can be changed.
    pub fn clipped(self, area: Rectangle) -> Self {
        Self { clip: self.clip.intersection(area), ..self }
    }

    /// Only the pixels in `area`, whose corner becomes the origin.
    pub fn part(self, area: Rectangle) -> Self {
        let area = area.intersection(self.bounds);
        let start = area.y() as usize * self.stride + area.x() as usize;
        Self {
            pixels: self.pixels.get(start..).unwrap_or_default(),
            stride: self.stride,
            bounds: Rectangle::new(0, 0, area.width(), area.height()),
            clip: self.clip.intersection(area).moved(-area.x(), -area.y()),
        }
    }

    /// The pixels of row `y` from `left` to before `right`, which must be in the bounds.
    fn row(&self, y: i32, left: i32, right: i32) -> &'a [AtomicU32] {
        let start = y as usize * self.stride;
        &self.pixels[start + left as usize..start + right as usize]
    }

    pub fn fill(&self, area: Rectangle, color: Color) {
        let area = area.intersection(self.clip);
        for y in area.y()..area.bottom() {
            for pixel in self.row(y, area.x(), area.right()) {
                pixel.store(color.0, Relaxed);
            }
        }
    }

    /// Fills the outermost `thickness` pixels of `area`.
    pub fn border(&self, area: Rectangle, thickness: i32, color: Color) {
        let (top, rest) = area.split_top(thickness);
        let (rest, bottom) = rest.split_bottom(thickness);
        let (left, rest) = rest.split_left(thickness);
        let (_, right) = rest.split_right(thickness);
        for side in [top, bottom, left, right] {
            self.fill(side, color);
        }
    }

    /// Halves the brightness of `area`.
    pub fn dim(&self, area: Rectangle) {
        const LOWER_BITS: u32 = 0x7f_7f7f;
        let area = area.intersection(self.clip);
        for y in area.y()..area.bottom() {
            for pixel in self.row(y, area.x(), area.right()) {
                pixel.store(pixel.load(Relaxed) >> 1 & LOWER_BITS, Relaxed);
            }
        }
    }

    /// Draws the pixels of `source` that are in its clip, with its corner at `x` and `y`.
    pub fn copy(&self, source: &Canvas, x: i32, y: i32) {
        let area = source.clip.moved(x, y).intersection(self.clip);
        for row in area.y()..area.bottom() {
            let target = self.row(row, area.x(), area.right());
            let source = source.row(row - y, area.x() - x, area.right() - x);
            for (target, source) in target.iter().zip(source) {
                target.store(source.load(Relaxed), Relaxed);
            }
        }
    }

    /// Draws one line of text with its top left corner at `x` and `y`. The background stays.
    pub fn text(&self, x: i32, y: i32, text: &str, style: TextStyle, color: Color) {
        let mut x = x;
        for character in text.bytes() {
            if x >= self.clip.right() {
                return;
            }
            self.character(x, y, character, style, color);
            x = x.saturating_add(style.cell_width());
        }
    }

    /// One line in the middle of the height of `area`, from its left edge. Text that is too long ends
    /// in two dots.
    pub fn text_in(&self, area: Rectangle, text: &str, style: TextStyle, color: Color) {
        let canvas = self.clipped(area);
        let y = area.centered(0, style.height()).y();
        let cells = usize::try_from(area.width() / style.cell_width()).unwrap_or_default();
        if text.len() <= cells {
            return canvas.text(area.x(), y, text, style, color);
        }
        let kept = text.get(..cells.saturating_sub(CUT_OFF.len())).unwrap_or_default();
        canvas.text(area.x(), y, kept, style, color);
        canvas.text(area.x().saturating_add(style.width(kept)), y, CUT_OFF, style, color);
    }

    /// As [`Self::text_in`], but also in the middle of the width.
    pub fn text_centered(&self, area: Rectangle, text: &str, style: TextStyle, color: Color) {
        let width = style.width(text).min(area.width());
        self.text_in(area.centered(width, area.height()), text, style, color);
    }

    /// Bytes that aren't printable ASCII get the replacement glyph.
    pub fn character(&self, x: i32, y: i32, character: u8, style: TextStyle, color: Color) {
        let cell = Rectangle::new(x, y, style.cell_width(), style.height());
        if character == b' ' || cell.intersection(self.clip).is_empty() {
            return;
        }
        for (row, &bits) in (0..).zip(glyph(char::from(character))) {
            // The last column of every glyph is empty.
            let bits = if style.is_bold { bits | bits >> 1 } else { bits };
            for column in (0..GLYPH_WIDTH as i32).filter(|column| bits << column & 0x80 != 0) {
                let (left, top) = (column * style.pixels, row * style.pixels);
                let pixel = Rectangle::new(x, y, style.pixels, style.pixels).moved(left, top);
                self.fill(pixel, color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::{BONE, INK};

    const WIDTH: i32 = 20;
    const HEIGHT: i32 = 18;
    const STRIDE: usize = 25;
    const UNTOUCHED: u32 = 0x55;

    /// Draws into rows with a gap behind each, which must stay as it was.
    fn draw(action: impl Fn(Canvas)) -> Vec<Vec<u32>> {
        let mut pixels = vec![UNTOUCHED; STRIDE * HEIGHT as usize];
        action(Canvas::new(as_pixels(&mut pixels), WIDTH, HEIGHT, STRIDE).unwrap());
        let rows = pixels.chunks(STRIDE).map(|row| {
            assert!(row[WIDTH as usize..].iter().all(|&pixel| pixel == UNTOUCHED));
            row[..WIDTH as usize].to_vec()
        });
        rows.collect()
    }

    fn count(rows: &[Vec<u32>], color: Color) -> usize {
        rows.iter().flatten().filter(|&&pixel| pixel == color.0).count()
    }

    #[test]
    fn too_few_pixels_are_refused() {
        let pixels = [const { AtomicU32::new(0) }; 12];
        assert!(Canvas::new(&pixels, 3, 4, 3).is_some());
        assert!(Canvas::new(&pixels, 3, 5, 3).is_none());
        assert!(Canvas::new(&pixels, 4, 3, 3).is_none());
        assert!(Canvas::new(&pixels, -1, 3, 3).is_none());
        assert!(Canvas::new(&pixels, 1, i32::MAX, usize::MAX).is_none());
    }

    #[test]
    fn nothing_leaves_the_canvas_or_the_clip() {
        let everything = Rectangle::new(i32::MIN, i32::MIN, i32::MAX, i32::MAX);
        draw(|canvas| canvas.fill(everything.moved(i32::MAX, i32::MAX), INK));
        let rows = draw(|canvas| {
            let canvas = canvas.clipped(Rectangle::new(-5, 3, 7, 4));
            canvas.fill(Rectangle::new(-100, -100, 1000, 1000), INK);
            canvas.text(-3, -3, "Outside and inside", TextStyle::heading(Scale::ONE), INK);
            canvas.text(i32::MAX - 1, i32::MAX - 1, "Far", TextStyle::plain(Scale::ONE), INK);
        });
        assert_eq!(count(&rows, INK), 2 * 4);
        assert_eq!((rows[3][0], rows[6][1], rows[7][0]), (INK.0, INK.0, UNTOUCHED));
    }

    #[test]
    fn a_part_has_its_own_origin_and_ends() {
        let rows = draw(|canvas| {
            let part = canvas.clipped(Rectangle::new(0, 0, 9, 9)).part(Rectangle::new(5, 6, 99, 7));
            assert_eq!(part.bounds(), Rectangle::new(0, 0, WIDTH - 5, 7));
            part.fill(Rectangle::new(-9, -9, 99, 99), INK);
        });
        assert_eq!(count(&rows, INK), 4 * 3);
        assert_eq!((rows[6][5], rows[8][8]), (INK.0, INK.0));
    }

    #[test]
    fn a_border_is_only_the_edge() {
        let rows = draw(|canvas| canvas.border(Rectangle::new(1, 1, 6, 5), 2, INK));
        assert_eq!(count(&rows, INK), 6 * 5 - 2);
        assert_eq!((rows[3][3], rows[3][4], rows[3][2]), (UNTOUCHED, UNTOUCHED, INK.0));
    }

    #[test]
    fn text_has_the_pixels_of_its_glyphs() {
        let rows = draw(|canvas| canvas.text(3, 1, "L", TextStyle::plain(Scale::ONE), BONE));
        for (row, &bits) in glyph('L').iter().enumerate() {
            for column in 0..GLYPH_WIDTH {
                let is_set = bits << column & 0x80 != 0;
                assert_eq!(rows[row + 1][column + 3] == BONE.0, is_set, "{row} {column}");
            }
        }
        let bold = draw(|canvas| canvas.text(0, 0, "L", TextStyle::bold(Scale::ONE), BONE));
        assert_eq!(bold[2][..6], [UNTOUCHED, BONE.0, BONE.0, BONE.0, UNTOUCHED, UNTOUCHED]);
        let large = draw(|canvas| canvas.text(0, 0, "L", TextStyle::heading(Scale::ONE), BONE));
        assert_eq!(large[4][..7].iter().filter(|&&pixel| pixel == BONE.0).count(), 4);
    }

    #[test]
    fn text_that_is_too_long_ends_in_dots() {
        let style = TextStyle::plain(Scale::ONE);
        let area = Rectangle::new(0, 0, 4 * 8, 16);
        let picture = |action: &dyn Fn(Canvas)| {
            let mut pixels = vec![0; 40 * 16];
            action(Canvas::new(as_pixels(&mut pixels), 40, 16, 40).unwrap());
            pixels
        };
        let expected = picture(&|canvas| canvas.text(0, 0, "ab..", style, INK));
        assert_eq!(picture(&|canvas| canvas.text_in(area, "abcde", style, INK)), expected);
        let expected = picture(&|canvas| canvas.text(0, 0, "abcd", style, INK));
        assert_eq!(picture(&|canvas| canvas.text_in(area, "abcd", style, INK)), expected);
        let expected = picture(&|canvas| canvas.text(8, 0, "ab", style, INK));
        assert_eq!(picture(&|canvas| canvas.text_centered(area, "ab", style, INK)), expected);
    }

    #[test]
    fn a_copy_takes_only_the_clip_of_its_source() {
        let mut pixels = vec![INK.0; 100];
        let source = Canvas::new(as_pixels(&mut pixels), 10, 10, 10).unwrap();
        let rows = draw(|canvas| {
            canvas.copy(&source.clipped(Rectangle::new(8, 8, 9, 9)), -7, 2);
            canvas.copy(&source, WIDTH - 1, HEIGHT - 1);
            canvas.copy(&source, i32::MAX, i32::MIN);
        });
        assert_eq!(count(&rows, INK), 4 + 1);
        assert_eq!((rows[10][1], rows[11][2], rows[17][19]), (INK.0, INK.0, INK.0));
    }

    #[test]
    fn dimming_keeps_the_channels_apart() {
        let rows = draw(|canvas| {
            canvas.fill(canvas.bounds(), Color(0x01_ff81));
            canvas.dim(Rectangle::new(0, 0, 1, 1));
        });
        assert_eq!((rows[0][0], rows[0][1]), (0x00_7f40, 0x01_ff81));
    }
}
