//! Memory that several processes can have at the same time.

use super::frames_after_boot;
use super::objects::{Maker, ObjectId, ObjectTable};
use super::shared_frames::SharedFrames;
use crate::sync::SpinLock;
use abi::Error;
use abi::layout::PAGE_SIZE;
use abi::limits::SHARED_BYTES;

static OBJECTS: SpinLock<ObjectTable<SharedFrames>> = SpinLock::new(ObjectTable::EMPTY);

/// Makes an object with one reference.
pub fn create(maker: Maker, byte_length: u64) -> Result<ObjectId, Error> {
    if byte_length == 0 {
        return Err(Error::InvalidArgument);
    }
    if byte_length > SHARED_BYTES {
        return Err(Error::LimitReached);
    }
    let pages = byte_length.div_ceil(PAGE_SIZE);
    let id = OBJECTS.lock().reserve(maker, pages, frames_after_boot() / 2)?;
    match SharedFrames::allocate(pages) {
        Some(frames) => {
            OBJECTS.lock().complete(id, frames);
            Ok(id)
        }
        None => {
            OBJECTS.lock().release(id);
            Err(Error::OutOfMemory)
        }
    }
}

/// Adds a reference, which a later [`release`] must drop.
pub fn retain(id: ObjectId) {
    OBJECTS.lock().retain(id);
}

/// Drops a reference, and frees the memory if that was the last one.
pub fn release(id: ObjectId) {
    let frames = OBJECTS.lock().release(id);
    if let Some(frames) = frames {
        // SAFETY: every page table entry and every copy by the kernel has a reference as long as it
        // uses the frames.
        unsafe { frames.free() };
    }
}

/// The caller must have a reference as long as it uses them.
pub fn frames(id: ObjectId) -> SharedFrames {
    OBJECTS.lock().frames(id)
}

pub fn count() -> usize {
    OBJECTS.lock().count()
}
