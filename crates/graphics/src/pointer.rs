//! The shapes of the pointer.

use crate::palette::{BONE, INK};
use crate::{Canvas, Rectangle, Scale};

/// `#` is the outline and `o` the inside.
type Drawing = [&'static str; 16];

const ARROW: Drawing = [
    "##..........",
    "#o##........",
    "#ooo##......",
    "#ooooo##....",
    ".#ooooooo##.",
    ".#ooooooooo#",
    ".#oooooo###.",
    "..#ooooo#...",
    "..#oo#ooo#..",
    "..#oo##ooo#.",
    "...#o#.#ooo#",
    "...#o#..#o#.",
    "....#....#..",
    "............",
    "............",
    "............",
];

const RESIZE_DIAGONAL: Drawing = [
    "########....",
    "#ooooo#.....",
    "#oooo#......",
    "#ooooo#.....",
    "#oo#ooo#....",
    "#o#.#ooo#.##",
    "##...#ooo#o#",
    "#.....#ooooo",
    "......#oooo#",
    ".....#ooooo#",
    "....########",
    "............",
    "............",
    "............",
    "............",
    "............",
];

const RESIZE_ACROSS: Drawing = [
    "............",
    "..##....##..",
    ".#o#....#o#.",
    "#oo######oo#",
    "oooooooooooo",
    "#oo######oo#",
    ".#o#....#o#.",
    "..##....##..",
    "............",
    "............",
    "............",
    "............",
    "............",
    "............",
    "............",
    "............",
];

const RESIZE_DOWN: Drawing = [
    "....####....",
    "...#oooo#...",
    "..#oooooo#..",
    "..####o###..",
    "....#oo#....",
    "....#oo#....",
    "....#oo#....",
    "....#oo#....",
    "..###o####..",
    "..#oooooo#..",
    "...#oooo#...",
    "....####....",
    "............",
    "............",
    "............",
    "............",
];

const TEXT: Drawing = [
    ".####.####..",
    "#oooo#oooo#.",
    ".###ooo###..",
    "...#ooo#....",
    "....#o#.....",
    "....#o#.....",
    "....#o#.....",
    "....#o#.....",
    "....#o#.....",
    "....#o#.....",
    "....#o#.....",
    "....#o#.....",
    "...#ooo#....",
    ".###ooo###..",
    "#oooo#oooo#.",
    ".####.####..",
];

const COLUMNS: i32 = 12;
const ROWS: i32 = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PointerShape {
    #[default]
    Arrow,
    /// Over text that can be written or marked.
    Text,
    ResizeAcross,
    ResizeDown,
    ResizeDiagonal,
}

impl PointerShape {
    const fn drawing(self) -> &'static Drawing {
        match self {
            Self::Arrow => &ARROW,
            Self::Text => &TEXT,
            Self::ResizeAcross => &RESIZE_ACROSS,
            Self::ResizeDown => &RESIZE_DOWN,
            Self::ResizeDiagonal => &RESIZE_DIAGONAL,
        }
    }

    /// The pixel of the drawing that lies on the position of the pointer.
    const fn tip(self) -> (i32, i32) {
        match self {
            Self::Arrow => (0, 0),
            Self::Text => (5, 8),
            Self::ResizeAcross => (6, 4),
            Self::ResizeDown => (6, 6),
            Self::ResizeDiagonal => (6, 5),
        }
    }

    /// What the pointer covers when it is at `x` and `y`.
    pub fn area(self, x: i32, y: i32, scale: Scale) -> Rectangle {
        let (right, down) = self.tip();
        Rectangle::new(x, y, scale.of(COLUMNS), scale.of(ROWS))
            .moved(-scale.of(right), -scale.of(down))
    }

    pub fn draw(self, canvas: &Canvas, x: i32, y: i32, scale: Scale) {
        let area = self.area(x, y, scale);
        if area.intersection(canvas.clip()).is_empty() {
            return;
        }
        for (row, line) in (0..).zip(self.drawing()) {
            for (column, mark) in (0..).zip(line.bytes()) {
                let color = match mark {
                    b'#' => INK,
                    b'o' => BONE,
                    _ => continue,
                };
                let pixel = Rectangle::new(area.x(), area.y(), scale.of(1), scale.of(1));
                canvas.fill(pixel.moved(scale.of(column), scale.of(row)), color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{as_pixels, palette::DESK};

    const SHAPES: [PointerShape; 5] = [
        PointerShape::Arrow,
        PointerShape::Text,
        PointerShape::ResizeAcross,
        PointerShape::ResizeDown,
        PointerShape::ResizeDiagonal,
    ];

    #[test]
    fn drawings_are_complete() {
        for shape in SHAPES {
            for line in shape.drawing() {
                assert_eq!(line.len(), COLUMNS as usize, "{shape:?}");
                assert!(line.bytes().all(|mark| b"#o.".contains(&mark)));
            }
        }
    }

    #[test]
    fn a_shape_stays_in_its_area_and_marks_its_tip() {
        for shape in SHAPES {
            for number in 1..=3 {
                let scale = Scale::from_number(number).unwrap();
                let mut pixels = vec![DESK.0; 200 * 200];
                let canvas = Canvas::new(as_pixels(&mut pixels), 200, 200, 200).unwrap();
                shape.draw(&canvas, 100, 100, scale);
                let area = shape.area(100, 100, scale);
                assert!(area.contains(100, 100));
                assert_ne!(pixels[100 * 200 + 100], DESK.0, "{shape:?}");
                for (index, &pixel) in (0..).zip(&pixels) {
                    assert!(pixel == DESK.0 || area.contains(index % 200, index / 200));
                }
            }
        }
    }
}
