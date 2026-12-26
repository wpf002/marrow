//! What the user sees: the picture in the memory of the desktop, and its copy on the screen.

use abi::Error;
use desktop::pixels::Pixels;
use graphics::{Damage, Rectangle};
use user::display::Display;
use windows::{Metrics, Scene, compose};

pub struct Screen {
    pub display: Display,
    picture: Pixels,
    pub metrics: Metrics,
}

impl Screen {
    pub fn open() -> Result<Self, Error> {
        let display = Display::open()?;
        let metrics = Metrics::new(display.size().width, display.size().height);
        let picture = Pixels::new((metrics.screen.width(), metrics.screen.height()))?;
        Ok(Self { display, picture, metrics })
    }

    /// Draws the damage and shows it.
    pub fn show(&self, scene: &Scene, damage: &Damage) -> Result<(), Error> {
        let canvas = self.picture.canvas().ok_or(Error::InvalidArgument)?;
        let mut areas = [abi::RawRectangle::default(); abi::limits::RECTANGLES];
        let mut count = 0;
        for (raw, &area) in areas.iter_mut().zip(damage.rectangles()) {
            let area = area.intersection(canvas.bounds());
            if !area.is_empty() {
                compose(&canvas, scene, area);
                *raw = raw_area(area);
                count += 1;
            }
        }
        // The areas with something in them are first, because all others are left out.
        areas.sort_unstable_by_key(|area| area.width == 0);
        match areas.get(..count) {
            Some(shown) if count > 0 => self.display.present(self.picture.memory(), shown),
            _ => Ok(()),
        }
    }
}

fn raw_area(area: Rectangle) -> abi::RawRectangle {
    abi::RawRectangle {
        x: area.x().unsigned_abs(),
        y: area.y().unsigned_abs(),
        width: area.width().unsigned_abs(),
        height: area.height().unsigned_abs(),
    }
}
