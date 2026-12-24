//! Reads text back from a screenshot of the kernel console.

use std::collections::HashMap;

use font::{GLYPH_HEIGHT, GLYPH_WIDTH};

use crate::ppm::{Color, Image};

pub type GlyphSource = fn(char) -> &'static [u8; GLYPH_HEIGHT];

const PRINTABLE: std::ops::RangeInclusive<char> = ' '..='~';
/// Stands for a cell that matches no glyph.
const UNREADABLE: char = '\u{fffd}';

/// Splits the image into character cells from the top left corner and returns one string per row,
/// without trailing spaces. The most common colour is the background.
pub fn decode(image: &Image, glyph: GlyphSource) -> Vec<String> {
    let background = most_common_color(&image.pixels);
    let columns = image.width / GLYPH_WIDTH;
    let rows = image.height / GLYPH_HEIGHT;
    (0..rows)
        .map(|row| {
            let line: String = (0..columns)
                .map(|column| read_character(&cell(image, background, column, row), glyph))
                .collect();
            line.trim_end().to_owned()
        })
        .collect()
}

fn most_common_color(pixels: &[Color]) -> Color {
    let mut counts: HashMap<Color, usize> = HashMap::new();
    for &pixel in pixels {
        *counts.entry(pixel).or_default() += 1;
    }
    counts.into_iter().max_by_key(|&(_, count)| count).map_or([0; 3], |(color, _)| color)
}

fn cell(image: &Image, background: Color, column: usize, row: usize) -> [u8; GLYPH_HEIGHT] {
    std::array::from_fn(|line| {
        let start = (row * GLYPH_HEIGHT + line) * image.width + column * GLYPH_WIDTH;
        image.pixels[start..start + GLYPH_WIDTH]
            .iter()
            .fold(0, |bits, &pixel| bits << 1 | u8::from(pixel != background))
    })
}

fn read_character(cell: &[u8; GLYPH_HEIGHT], glyph: GlyphSource) -> char {
    PRINTABLE.into_iter().find(|&character| glyph(character) == cell).unwrap_or(UNREADABLE)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BACKGROUND: Color = [10, 20, 30];
    const FOREGROUND: Color = [200, 210, 220];

    const BLANK: [u8; GLYPH_HEIGHT] = [0; GLYPH_HEIGHT];
    /// Asymmetric in both directions, so mirrored or transposed decoding fails.
    const LETTER_L: [u8; GLYPH_HEIGHT] =
        [0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0xfe, 0, 0, 0];
    const LETTER_I: [u8; GLYPH_HEIGHT] = [0x01; GLYPH_HEIGHT];
    const REPLACEMENT: [u8; GLYPH_HEIGHT] = [0xff; GLYPH_HEIGHT];

    fn synthetic_glyph(character: char) -> &'static [u8; GLYPH_HEIGHT] {
        match character {
            ' ' => &BLANK,
            'L' => &LETTER_L,
            'I' => &LETTER_I,
            _ => &REPLACEMENT,
        }
    }

    fn render(lines: &[&str], width: usize, height: usize, glyph: GlyphSource) -> Image {
        let mut pixels = vec![BACKGROUND; width * height];
        for (row, line) in lines.iter().enumerate() {
            for (column, character) in line.chars().enumerate() {
                for (y, bits) in glyph(character).iter().enumerate() {
                    for x in (0..GLYPH_WIDTH).filter(|x| bits & (0x80 >> x) != 0) {
                        let line_start = (row * GLYPH_HEIGHT + y) * width;
                        pixels[line_start + column * GLYPH_WIDTH + x] = FOREGROUND;
                    }
                }
            }
        }
        Image { width, height, pixels }
    }

    #[test]
    fn reads_positions_and_inner_spaces() {
        let image = render(&["LI L", "", " I"], 50, 60, synthetic_glyph);
        assert_eq!(decode(&image, synthetic_glyph), ["LI L", "", " I"]);
    }

    #[test]
    fn a_damaged_cell_is_unreadable() {
        let mut image = render(&["LL"], 80, 32, synthetic_glyph);
        image.pixels[GLYPH_WIDTH + 3] = FOREGROUND;
        assert_eq!(decode(&image, synthetic_glyph), ["L\u{fffd}", ""]);
    }

    #[test]
    fn an_empty_image_has_no_lines() {
        let image = Image { width: 0, height: 0, pixels: vec![] };
        assert!(decode(&image, synthetic_glyph).is_empty());
    }

    #[test]
    fn every_printable_character_of_the_console_font_is_readable() {
        let text: String = ('!'..='~').collect();
        let image = render(&[&text], 1024, 768, font::glyph);
        assert_eq!(decode(&image, font::glyph)[0], text);
    }
}
