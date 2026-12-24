//! The MarrowOS 8x16 bitmap font. The glyphs are drawn in `glyphs.txt`, next to this file.
#![no_std]

pub const GLYPH_WIDTH: usize = 8;
pub const GLYPH_HEIGHT: usize = 16;

type Glyph = [u8; GLYPH_HEIGHT];

const FIRST_CHARACTER: u32 = 0x20;
const LAST_CHARACTER: u32 = 0x7e;
const REPLACEMENT_INDEX: usize = (LAST_CHARACTER - FIRST_CHARACTER + 1) as usize;
const GLYPH_COUNT: usize = REPLACEMENT_INDEX + 1;
const GLYPHS_PER_BAND: usize = 8;

static GLYPHS: [Glyph; GLYPH_COUNT] = parse_sheet(include_bytes!("glyphs.txt"));

/// The bitmap for `character`, one byte per row from the top, with the leftmost pixel in the most
/// significant bit. Characters outside U+0020..=U+007E get the replacement glyph.
pub fn glyph(character: char) -> &'static [u8; GLYPH_HEIGHT] {
    match character as u32 {
        code @ FIRST_CHARACTER..=LAST_CHARACTER => &GLYPHS[(code - FIRST_CHARACTER) as usize],
        _ => &GLYPHS[REPLACEMENT_INDEX],
    }
}

/// Runs at compile time, so a malformed sheet fails the build.
const fn parse_sheet(sheet: &[u8]) -> [Glyph; GLYPH_COUNT] {
    let mut glyphs = [[0; GLYPH_HEIGHT]; GLYPH_COUNT];
    let mut position = 0;
    let mut pixel_line = 0;
    while position < sheet.len() {
        if is_pixel(sheet[position]) {
            let band = pixel_line / GLYPH_HEIGHT;
            let row = pixel_line % GLYPH_HEIGHT;
            let mut column = 0;
            while column < GLYPHS_PER_BAND {
                glyphs[band * GLYPHS_PER_BAND + column][row] = parse_row(sheet, position);
                position += GLYPH_WIDTH;
                let separator = if column + 1 == GLYPHS_PER_BAND { b'\n' } else { b'|' };
                assert!(sheet[position] == separator, "glyph rows must be 8 pixels wide");
                position += 1;
                column += 1;
            }
            pixel_line += 1;
        } else {
            while sheet[position] != b'\n' {
                position += 1;
            }
            position += 1;
        }
    }
    assert!(pixel_line * GLYPHS_PER_BAND == GLYPH_COUNT * GLYPH_HEIGHT, "wrong number of rows");
    glyphs
}

const fn parse_row(sheet: &[u8], start: usize) -> u8 {
    let mut row = 0;
    let mut column = 0;
    while column < GLYPH_WIDTH {
        let pixel = sheet[start + column];
        assert!(is_pixel(pixel), "glyph rows may only contain '.' and '#'");
        row = row << 1 | (pixel == b'#') as u8;
        column += 1;
    }
    row
}

const fn is_pixel(byte: u8) -> bool {
    matches!(byte, b'.' | b'#')
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLANK: Glyph = [0; GLYPH_HEIGHT];
    const RIGHTMOST_PIXEL: u8 = 1;

    #[test]
    fn every_pair_of_glyphs_differs() {
        for (index, first) in GLYPHS.iter().enumerate() {
            for (offset, second) in GLYPHS[index + 1..].iter().enumerate() {
                assert_ne!(first, second, "glyphs {index} and {}", index + 1 + offset);
            }
        }
    }

    #[test]
    fn only_the_space_is_blank() {
        assert_eq!(glyph(' '), &BLANK);
        for character in '!'..='~' {
            assert_ne!(glyph(character), &BLANK, "{character:?}");
        }
    }

    #[test]
    fn characters_outside_the_range_get_the_replacement() {
        let replacement = glyph('\u{fffd}');
        assert_ne!(replacement, &BLANK);
        for character in ['\0', '\n', '\u{1f}', '\u{7f}', '\u{e9}', char::MAX] {
            assert_eq!(glyph(character), replacement, "{character:?}");
        }
        for character in ' '..='~' {
            assert_ne!(glyph(character), replacement, "{character:?}");
        }
    }

    #[test]
    fn neighbouring_cells_never_touch() {
        for (index, glyph) in GLYPHS.iter().enumerate() {
            assert!(glyph.iter().all(|row| row & RIGHTMOST_PIXEL == 0), "glyph {index}");
            assert_eq!((glyph[0], glyph[GLYPH_HEIGHT - 1]), (0, 0), "glyph {index}");
        }
    }

    #[test]
    fn the_sheet_is_read_in_code_point_order_from_the_left() {
        assert_eq!(
            glyph('L'),
            &[0, 0, 0x60, 0x60, 0x60, 0x60, 0x60, 0x60, 0x60, 0x60, 0x60, 0x7e, 0, 0, 0, 0]
        );
        assert_eq!(glyph('_')[13], 0xfe);
    }
}
