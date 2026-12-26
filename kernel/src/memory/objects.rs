//! Objects of shared memory: who made them, and how many references there are.

use abi::layout::PAGE_SIZE;
use abi::limits::{SHARED_BYTES, SHARED_OBJECTS};
use abi::{Error, SYSTEM_USER};

/// Whoever has one holds a reference: a descriptor, a message or a mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjectId(u8);

/// Whom the memory of an object counts for. The limit of a process ends with it, but what it has made
/// can live on with others. Then the limit of the user still holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Maker {
    /// The number of the process.
    pub process: u64,
    pub user: u32,
}

struct Object<Frames> {
    maker: Maker,
    pages: u64,
    references: usize,
    /// `None` until the frames are there.
    frames: Option<Frames>,
}

pub struct ObjectTable<Frames>([Option<Object<Frames>>; SHARED_OBJECTS]);

impl<Frames: Copy> ObjectTable<Frames> {
    pub const EMPTY: Self = Self([const { None }; SHARED_OBJECTS]);

    /// Counts an object of that many pages, which must be followed by [`Self::complete`] or
    /// [`Self::release`]. All objects together can have `most_pages`, and those of a user who isn't
    /// the system half of that.
    pub fn reserve(
        &mut self,
        maker: Maker,
        pages: u64,
        most_pages: u64,
    ) -> Result<ObjectId, Error> {
        let pages_of = |matches: &dyn Fn(&Maker) -> bool| -> u64 {
            let objects = self.0.iter().flatten();
            objects.filter(|object| matches(&object.maker)).map(|object| object.pages).sum()
        };
        let is_too_much = |used: u64, most: u64| pages > most.saturating_sub(used);
        let of_process = pages_of(&|other| other.process == maker.process);
        let of_user = pages_of(&|other| other.user == maker.user);
        if is_too_much(of_process, SHARED_BYTES / PAGE_SIZE)
            || is_too_much(pages_of(&|_| true), most_pages)
            || (maker.user != SYSTEM_USER && is_too_much(of_user, most_pages / 2))
        {
            return Err(Error::LimitReached);
        }
        let free = self.0.iter().position(Option::is_none).ok_or(Error::LimitReached)?;
        self.0[free] = Some(Object { maker, pages, references: 1, frames: None });
        Ok(ObjectId(free as u8))
    }

    fn get(&mut self, id: ObjectId) -> &mut Object<Frames> {
        self.0[usize::from(id.0)].as_mut().expect("a reference keeps its object")
    }

    pub fn complete(&mut self, id: ObjectId, frames: Frames) {
        self.get(id).frames = Some(frames);
    }

    pub fn frames(&mut self, id: ObjectId) -> Frames {
        self.get(id).frames.expect("only complete objects are handed out")
    }

    pub fn retain(&mut self, id: ObjectId) {
        self.get(id).references += 1;
    }

    /// Returns the frames if this was the last reference.
    pub fn release(&mut self, id: ObjectId) -> Option<Frames> {
        let object = self.get(id);
        object.references -= 1;
        if object.references > 0 {
            return None;
        }
        self.0[usize::from(id.0)].take()?.frames
    }

    pub fn count(&self) -> usize {
        self.0.iter().flatten().count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOST_OF_PROCESS: u64 = SHARED_BYTES / PAGE_SIZE;

    fn maker(process: u64, user: u32) -> Maker {
        Maker { process, user }
    }

    #[test]
    fn the_last_reference_gives_the_frames_back() {
        let mut table = ObjectTable::EMPTY;
        let id = table.reserve(maker(1, 0), 1, 100).unwrap();
        table.complete(id, "frames");
        table.retain(id);
        assert_eq!((table.release(id), table.frames(id)), (None, "frames"));
        assert_eq!((table.release(id), table.count()), (Some("frames"), 0));
        let incomplete = table.reserve(maker(1, 0), 1, 100).unwrap();
        assert_eq!((table.release(incomplete), table.count()), (None, 0));
    }

    #[test]
    fn memory_counts_for_the_process_the_user_and_the_machine() {
        let most = 3 * MOST_OF_PROCESS;
        let mut table = ObjectTable::<()>::EMPTY;
        let first = table.reserve(maker(1, 1000), MOST_OF_PROCESS, most).unwrap();
        let refused = Err(Error::LimitReached);
        assert_eq!(table.reserve(maker(1, 1000), 1, most), refused, "the process has its share");
        assert_eq!(table.reserve(maker(2, 1000), MOST_OF_PROCESS / 2 + 1, most), refused);
        table.reserve(maker(2, 1000), MOST_OF_PROCESS / 2, most).unwrap();
        assert_eq!(table.reserve(maker(3, 1000), 1, most), refused, "the user has half");
        table.reserve(maker(4, 0), MOST_OF_PROCESS, most).unwrap();
        assert_eq!(table.reserve(maker(5, 0), MOST_OF_PROCESS / 2 + 1, most), refused);
        table.reserve(maker(5, 0), MOST_OF_PROCESS / 2, most).unwrap();
        assert_eq!(table.reserve(maker(6, 0), 1, most), refused, "nothing is left");
        table.release(first);
        table.reserve(maker(1, 1000), MOST_OF_PROCESS, most).unwrap();
        assert_eq!(table.reserve(maker(7, 1001), u64::MAX, u64::MAX), refused);
    }

    #[test]
    fn there_is_a_limit_to_the_number_of_objects() {
        let mut table = ObjectTable::<()>::EMPTY;
        for process in 0..SHARED_OBJECTS as u64 {
            table.reserve(maker(process, 0), 1, 1000).unwrap();
        }
        assert_eq!(table.reserve(maker(99, 0), 1, 1000), Err(Error::LimitReached));
    }
}
