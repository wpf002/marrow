//! Buttons and the ring around what has the keyboard.

use graphics::palette::{BONE, CONTROL, CONTROL_BORDER, ERROR, FIELD, INK, MARROW};
use graphics::{Canvas, Rectangle, Scale, TextStyle};

pub const GAP: i32 = 8;
pub const PADDING: i32 = 12;
pub const CONTROL_HEIGHT: i32 = 32;
const RING: i32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonKind {
    /// At the bottom right. What the user most likely wants.
    Main,
    Other,
    /// Destroys something. Stands apart from the main button.
    Destructive,
}

pub fn button_width(text: &str, scale: Scale) -> i32 {
    TextStyle::bold(scale).width(text) + 2 * scale.of(PADDING)
}

pub fn draw_button(
    canvas: &Canvas,
    area: Rectangle,
    text: &str,
    kind: ButtonKind,
    scale: Scale,
    has_focus: bool,
) {
    let (fill, border, color, style) = match kind {
        ButtonKind::Main => (MARROW, MARROW, BONE, TextStyle::bold(scale)),
        ButtonKind::Other => (CONTROL, CONTROL_BORDER, INK, TextStyle::plain(scale)),
        ButtonKind::Destructive => (FIELD, ERROR, ERROR, TextStyle::bold(scale)),
    };
    canvas.fill(area, fill);
    canvas.border(area, scale.of(1), border);
    canvas.text_centered(area, text, style, color);
    if has_focus {
        draw_ring(canvas, area, scale);
    }
}

/// A ring outside of `area`, with a gap to it.
pub fn draw_ring(canvas: &Canvas, area: Rectangle, scale: Scale) {
    let ring = area.inset(-2 * scale.of(RING));
    canvas.border(ring, scale.of(RING), MARROW);
}
