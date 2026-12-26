//! The screen and the input, while a program has them.

use crate::drivers::input;
use crate::log;
use crate::memory::direct_map_address;
use crate::memory::objects::ObjectId;
use crate::memory::shared_frames::SharedFrames;
use crate::memory::shared_memory;
use crate::sync::SpinLock;
use abi::layout::PAGE_SIZE;
use abi::{Error, RawDisplay, RawRectangle, Readiness};
use core::ptr::with_exposed_provenance;

const PIXEL_BYTES: u64 = 4;

/// References to the one display.
static REFERENCES: SpinLock<usize> = SpinLock::new(0);

/// Takes the screen from the console, and returns its size.
pub fn open() -> Result<RawDisplay, Error> {
    let mut references = REFERENCES.lock();
    if *references > 0 {
        return Err(Error::Busy);
    }
    let (width, height) = log::lend_screen().ok_or(Error::NotFound)?;
    *references = 1;
    input::open_events();
    Ok(RawDisplay { width: width as u32, height: height as u32 })
}

pub fn retain() {
    *REFERENCES.lock() += 1;
}

pub fn release() {
    let mut references = REFERENCES.lock();
    if *references > 1 {
        *references -= 1;
        return;
    }
    // Nobody can add a reference without having one, or open the display while it has one.
    drop(references);
    input::close_events();
    log::take_screen_back();
    *REFERENCES.lock() = 0;
}

/// Whether a program has the display.
pub fn is_open() -> bool {
    *REFERENCES.lock() > 0
}

pub fn readiness() -> Readiness {
    if input::has_events() { Readiness::READABLE } else { Readiness::NONE }
}

/// As [`abi::Call::Present`]. The caller has references to the display and the object.
pub fn present(object: ObjectId, rectangles: &[RawRectangle]) -> Result<(), Error> {
    let (width, height) = log::with_lent_screen(|screen| (screen.width(), screen.height()))
        .ok_or(Error::BadDescriptor)?;
    let (width, height) = (width as u64, height as u64);
    let frames = shared_memory::frames(object);
    if frames.pages() != (width * height * PIXEL_BYTES).div_ceil(PAGE_SIZE) {
        return Err(Error::InvalidArgument);
    }
    let is_inside = |start: u32, length: u32, end: u64| {
        length > 0 && u64::from(start) + u64::from(length) <= end
    };
    if !rectangles
        .iter()
        .all(|part| is_inside(part.x, part.width, width) && is_inside(part.y, part.height, height))
    {
        return Err(Error::InvalidArgument);
    }
    for part in rectangles {
        for y in part.y..part.y + part.height {
            copy_row(&frames, width, (part.x.into(), y.into()), part.width.into());
        }
    }
    Ok(())
}

/// Copies a part of a row that lies inside the screen. Other threads can run after each.
fn copy_row(frames: &SharedFrames, width: u64, (left, y): (u64, u64), length: u64) {
    let mut x = left;
    log::with_lent_screen(|screen| {
        while x < left + length {
            let offset = (y * width + x) * PIXEL_BYTES;
            let in_page = (PAGE_SIZE - offset % PAGE_SIZE) / PIXEL_BYTES;
            let count = in_page.min(left + length - x);
            let start = direct_map_address(frames.frame(offset / PAGE_SIZE)) + offset % PAGE_SIZE;
            let source = with_exposed_provenance::<u32>(start as usize);
            // SAFETY: the caller has a reference to the object, so the frame stays, and `count` pixels
            // end within it. Programs can change them meanwhile, so the access is volatile. Every
            // value is a valid pixel.
            let pixels =
                (0..count as usize).map(|index| unsafe { source.add(index).read_volatile() });
            screen.write_row((x as usize, y as usize), pixels);
            x += count;
        }
    });
}
