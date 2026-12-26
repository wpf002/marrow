//! Finds text and windows in a screenshot by the glyphs of the font, wherever they are.

use font::{GLYPH_HEIGHT, GLYPH_WIDTH, glyph};

use crate::ppm::{Color, Image};

/// Headings are twice as large as other text, whose largest scale is 3.
const LARGEST_SCALE: usize = 6;
/// Up to here a title bar can have a sign beside its title.
const ABOVE_TITLE: usize = 4;

/// Where text was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
    pub is_bold: bool,
    pub color: Color,
}

impl Found {
    pub fn center(&self) -> (i32, i32) {
        ((self.x + self.width / 2) as i32, (self.y + self.height / 2) as i32)
    }
}

/// A window with its border.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

/// All places where `text` is drawn in one colour, from the top. `text` must not begin with a space.
pub fn find(image: &Image, text: &str) -> Vec<Found> {
    let mut all = Vec::new();
    for scale in 1..=LARGEST_SCALE {
        for is_bold in [false, true] {
            let needle = Needle::new(text, scale, is_bold);
            all.extend(needle.find_in(image));
        }
    }
    all
}

/// Text at one size as positions of pixels.
struct Needle {
    set: Vec<(usize, usize)>,
    clear: Vec<(usize, usize)>,
    width: usize,
    height: usize,
    is_bold: bool,
}

impl Needle {
    fn new(text: &str, scale: usize, is_bold: bool) -> Self {
        let mut needle = Self {
            set: Vec::new(),
            clear: Vec::new(),
            width: text.len() * GLYPH_WIDTH * scale,
            height: GLYPH_HEIGHT * scale,
            is_bold,
        };
        for (index, character) in text.chars().enumerate() {
            for (row, &bits) in glyph(character).iter().enumerate() {
                let bits = if is_bold { bits | bits >> 1 } else { bits };
                for column in 0..GLYPH_WIDTH {
                    let corner = ((index * GLYPH_WIDTH + column) * scale, row * scale);
                    // The last pixel of each square shows that the scale is not smaller.
                    let pixels = [corner, (corner.0 + scale - 1, corner.1 + scale - 1)];
                    let is_set = bits << column & 0x80 != 0;
                    let list = if is_set { &mut needle.set } else { &mut needle.clear };
                    list.extend(&pixels[..if scale == 1 { 1 } else { 2 }]);
                }
            }
        }
        needle
    }

    fn find_in(&self, image: &Image) -> Vec<Found> {
        let Some((&first, others)) = self.set.split_first() else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for y in 0..(image.height + 1).saturating_sub(self.height) {
            for x in 0..(image.width + 1).saturating_sub(self.width) {
                let pixel = |place: &(usize, usize)| {
                    image.pixels[(y + place.1) * image.width + x + place.0]
                };
                let color = pixel(&first);
                // Most of a picture is areas of one colour, which this rules out at once.
                let is_flat = self.clear.first().is_some_and(|place| pixel(place) == color);
                let is_here = !is_flat
                    && others.iter().all(|place| pixel(place) == color)
                    && self.clear.iter().all(|place| pixel(place) != color);
                if is_here {
                    let (width, height) = (self.width, self.height);
                    found.push(Found { x, y, width, height, is_bold: self.is_bold, color });
                }
            }
        }
        found
    }
}

/// The window with the focus that has this title, by the edges of its title bar. It must not reach
/// past the screen.
pub fn find_focused_window(image: &Image, title: &str) -> Option<Frame> {
    let pixel = |x: usize, y: usize| image.pixels.get(y * image.width + x).copied();
    find(image, title).into_iter().filter(|found| found.is_bold).find_map(|found| {
        let scale = found.height / GLYPH_HEIGHT;
        let row = found.y.checked_sub(ABOVE_TITLE * scale)?;
        let fill = pixel(found.x, row)?;
        let left = (0..found.x).rev().find(|&x| pixel(x, row) != Some(fill))?;
        let right = (found.x..image.width).find(|&x| pixel(x, row) != Some(fill))?;
        let border = pixel(left, row)?;
        // Buttons in the panel have no border in the colour of the title.
        if border != found.color || pixel(right, row) != Some(border) {
            return None;
        }
        let is_border = |x, y| pixel(x, y) == Some(border);
        let bottom = (row..image.height).take_while(|&y| is_border(left, y)).last()? + 1;
        let top = (0..=row).rev().take_while(|&y| is_border(left, y)).last()?;
        let first = (0..=left).rev().take_while(|&x| is_border(x, row)).last()?;
        let last = (right..image.width).take_while(|&x| is_border(x, row)).last()? + 1;
        Some(Frame { x: first, y: top, width: last - first, height: bottom - top })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use graphics::palette::{BONE, DESK, INK};
    use graphics::{Canvas, Rectangle, Scale, TextStyle, as_pixels};
    use windows::{Metrics, Panel, Scene, Stack, Title, compose};

    fn picture(width: usize, height: usize, draw: impl Fn(&Canvas)) -> Image {
        let mut pixels = vec![0; width * height];
        let canvas = Canvas::new(as_pixels(&mut pixels), width as i32, height as i32, width);
        draw(&canvas.unwrap());
        let color = |pixel: u32| [(pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8];
        Image { width, height, pixels: pixels.into_iter().map(color).collect() }
    }

    #[test]
    fn text_is_found_at_every_place_scale_and_weight() {
        for number in 1..=3 {
            let scale = Scale::from_number(number).unwrap();
            for (style, is_bold) in [
                (TextStyle::plain(scale), false),
                (TextStyle::bold(scale), true),
                (TextStyle::heading(scale), false),
            ] {
                let image = picture(700, 200, |canvas| {
                    canvas.fill(canvas.bounds(), DESK);
                    canvas.text(37, 51, "Log In", style, BONE);
                });
                let found = find(&image, "Log In");
                let place: Vec<_> =
                    found.iter().map(|one| (one.x, one.y, one.height, one.is_bold)).collect();
                assert_eq!(place, [(37, 51, style.height() as usize, is_bold)]);
                assert_eq!(find(&image, "Log Im"), []);
                assert_eq!(find(&image, "og I")[0].x, 37 + style.cell_width() as usize);
            }
        }
    }

    #[test]
    fn text_with_a_wrong_pixel_is_not_found() {
        let style = TextStyle::plain(Scale::ONE);
        let image = |x| {
            picture(100, 40, |canvas| {
                canvas.fill(canvas.bounds(), INK);
                canvas.text(10, 10, "ab", style, BONE);
                canvas.fill(Rectangle::new(x, 11, 1, 1), BONE);
            })
        };
        assert_eq!(find(&image(9), "ab").len(), 1);
        assert_eq!(find(&image(12), "ab").len(), 0);
    }

    #[test]
    fn a_window_is_found_by_its_title_bar() {
        for (width, height) in [(1280, 800), (2560, 1440)] {
            let mut stack = Stack::new(Metrics::new(width, height));
            stack.open(Title::new("Files"), (500, 300), (10, 10));
            let front = stack.open(Title::new("Terminal"), (600, 400), (10, 10)).unwrap();
            let panel = Panel::new(Title::new("will"));
            let image = picture(width as usize, height as usize, |canvas| {
                let scene = Scene {
                    stack: &stack,
                    surfaces: &|_| None,
                    panel: Some(&panel),
                    dialog: None,
                    pointer: None,
                };
                compose(canvas, &scene, canvas.bounds());
            });
            let frame = stack.get(front).unwrap().frame();
            let expected = Frame {
                x: frame.x() as usize,
                y: frame.y() as usize,
                width: frame.width() as usize,
                height: frame.height() as usize,
            };
            assert_eq!(find_focused_window(&image, "Terminal"), Some(expected));
            assert_eq!(find_focused_window(&image, "Files"), None);
        }
    }
}
