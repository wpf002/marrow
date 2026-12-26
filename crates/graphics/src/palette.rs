//! Every colour that the desktop and its programs use: bone, marrow and hide.

/// A pixel with red in bits 16 to 23, then green, then blue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color(pub(crate) u32);

/// Text on light surfaces, and the panel.
pub const INK: Color = Color(0x1c_1816);
/// Text on dark surfaces.
pub const BONE: Color = Color(0xf0_e2cb);
/// The main button, the focused title bar and selected rows.
pub const MARROW: Color = Color(0x7b_2528);
/// The background behind all windows.
pub const DESK: Color = Color(0x2f_2723);
/// Title bars of windows without the focus, and buttons in the panel.
pub const HIDE: Color = Color(0x4b_3f37);
/// Text on [`HIDE`] that is less important.
pub const PALE_HIDE: Color = Color(0xd2_c2aa);
/// Borders and rings on dark surfaces.
pub const DARK_BORDER: Color = Color(0x94_826f);
/// The content of windows.
pub const PAPER: Color = Color(0xf8_f1e4);
/// Fields that take text, and lists.
pub const FIELD: Color = Color(0xff_fbf3);
/// Buttons, column headers, and selected rows of a list without the focus.
pub const CONTROL: Color = Color(0xe8_dac2);
/// Borders of fields and buttons on light surfaces.
pub const CONTROL_BORDER: Color = Color(0x84_725f);
/// Less important text on light surfaces.
pub const MUTED: Color = Color(0x62_5447);
/// Errors, which always say in words what is wrong. Brighter than [`MARROW`].
pub const ERROR: Color = Color(0xb2_3a12);

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT_CONTRAST: f64 = 4.5;
    const BORDER_CONTRAST: f64 = 3.0;

    /// The relative luminance of WCAG 2.
    fn luminance(color: Color) -> f64 {
        let channel = |shift: u32| {
            let value = f64::from(color.0 >> shift & 0xff) / 255.0;
            if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }

    fn contrast(first: Color, second: Color) -> f64 {
        let (first, second) = (luminance(first) + 0.05, luminance(second) + 0.05);
        first.max(second) / first.min(second)
    }

    #[test]
    fn contrast_follows_the_definition() {
        assert!((contrast(Color(0), Color(0xff_ffff)) - 21.0).abs() < 0.001);
        assert!((contrast(Color(0x77_7777), Color(0xff_ffff)) - 4.478).abs() < 0.001);
    }

    #[test]
    fn text_can_be_read() {
        let pairs = [
            (BONE, INK),
            (BONE, DESK),
            (BONE, MARROW),
            (BONE, HIDE),
            (PALE_HIDE, HIDE),
            (PALE_HIDE, INK),
            (INK, PAPER),
            (INK, FIELD),
            (INK, CONTROL),
            (INK, BONE),
            (MUTED, PAPER),
            (MUTED, FIELD),
            (MUTED, CONTROL),
            (ERROR, PAPER),
            (ERROR, FIELD),
        ];
        for (text, background) in pairs {
            let contrast = contrast(text, background);
            assert!(contrast >= TEXT_CONTRAST, "{text:x?} on {background:x?}: {contrast}");
        }
    }

    #[test]
    fn borders_and_rings_can_be_seen() {
        let pairs = [
            (CONTROL_BORDER, PAPER),
            (CONTROL_BORDER, FIELD),
            (CONTROL_BORDER, CONTROL),
            (MARROW, PAPER),
            (MARROW, FIELD),
            (MARROW, CONTROL),
            (DARK_BORDER, DESK),
            (DARK_BORDER, INK),
            (BONE, INK),
            (BONE, HIDE),
            (BONE, MARROW),
        ];
        for (border, background) in pairs {
            let contrast = contrast(border, background);
            assert!(contrast >= BORDER_CONTRAST, "{border:x?} on {background:x?}: {contrast}");
        }
    }

    #[test]
    fn errors_differ_from_the_accent_by_brightness() {
        assert!(contrast(ERROR, MARROW) >= 1.5, "{}", contrast(ERROR, MARROW));
    }
}
