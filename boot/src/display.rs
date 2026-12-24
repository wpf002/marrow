//! Chooses the graphics mode handed to the kernel.

use bootinfo::PixelFormat;

/// A graphics mode as the firmware describes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayMode {
    pub width: usize,
    pub height: usize,
    /// Pixels from the start of one row to the start of the next.
    pub stride: usize,
    /// `None` if the mode has no linear framebuffer in a format the kernel can draw.
    pub pixel_format: Option<PixelFormat>,
}

impl DisplayMode {
    fn is_drawable(&self) -> bool {
        self.pixel_format.is_some()
            && self.width > 0
            && self.height > 0
            && self.stride >= self.width
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModeChoice {
    KeepCurrent,
    /// Index into the list of available modes.
    Switch(usize),
}

/// Keeps a drawable current mode, because firmware normally picked the panel's native
/// resolution. Otherwise takes the drawable mode with the most pixels.
pub fn choose_mode(current: &DisplayMode, available: &[DisplayMode]) -> Option<ModeChoice> {
    if current.is_drawable() {
        return Some(ModeChoice::KeepCurrent);
    }
    available
        .iter()
        .enumerate()
        .filter(|(_, mode)| mode.is_drawable())
        .max_by_key(|(_, mode)| mode.width.saturating_mul(mode.height))
        .map(|(index, _)| ModeChoice::Switch(index))
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn mode(width: usize, height: usize, pixel_format: Option<PixelFormat>) -> DisplayMode {
        DisplayMode { width, height, stride: width, pixel_format }
    }

    #[test]
    fn keeps_a_drawable_current_mode_even_if_a_larger_one_exists() {
        let current = mode(800, 600, Some(PixelFormat::Rgbx));
        let larger = mode(1920, 1080, Some(PixelFormat::Bgrx));
        assert_eq!(choose_mode(&current, &[current, larger]), Some(ModeChoice::KeepCurrent));
    }

    #[test]
    fn switches_to_the_largest_drawable_mode() {
        let current = mode(1024, 768, None);
        let available = [
            current,
            mode(800, 600, Some(PixelFormat::Rgbx)),
            mode(1280, 720, Some(PixelFormat::Bgrx)),
            mode(3840, 2160, None),
            DisplayMode { stride: 100, ..mode(2560, 1440, Some(PixelFormat::Bgrx)) },
        ];
        assert_eq!(choose_mode(&current, &available), Some(ModeChoice::Switch(2)));
    }

    #[test]
    fn reports_when_no_mode_is_drawable() {
        let current = mode(1024, 768, None);
        assert_eq!(choose_mode(&current, &[current]), None);
        assert_eq!(choose_mode(&current, &[mode(0, 0, Some(PixelFormat::Rgbx))]), None);
    }
}
