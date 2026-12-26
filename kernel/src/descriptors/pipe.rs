//! Pipes: rings of bytes with a number of readers and writers.

use abi::Error;
use abi::limits::PIPE_BYTES;
use alloc::vec::Vec;

/// Pipes that exist at one time.
pub const CAPACITY: usize = 64;
/// Of these, those that only `init` and the shells can make, so that a program with all others can't
/// keep the user from running a pipeline.
pub const RESERVED: usize = 8;

/// A pipe. Whoever has one holds a reference to one of its ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PipeId(u8);

impl PipeId {
    pub fn index(self) -> usize {
        self.0.into()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Reader,
    Writer,
}

pub struct Pipe {
    /// Has [`PIPE_BYTES`] bytes.
    buffer: Vec<u8>,
    /// Where the oldest byte lies.
    start: usize,
    length: usize,
    readers: usize,
    writers: usize,
}

/// What a reader or writer finds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// This many bytes were moved.
    Moved(usize),
    /// Nothing can be moved before the other end does something.
    MustWait,
    /// Nobody has the other end, and nothing is left to read.
    OtherEndClosed,
}

impl Pipe {
    /// Lets `copy` take the oldest bytes, at most `limit`, which must not be zero. They stay if it
    /// fails.
    pub fn read(
        &mut self,
        limit: usize,
        copy: impl FnOnce(&[u8]) -> Result<(), Error>,
    ) -> Result<Step, Error> {
        let count = limit.min(self.length).min(PIPE_BYTES - self.start);
        if count == 0 {
            return Ok(if self.writers == 0 { Step::OtherEndClosed } else { Step::MustWait });
        }
        copy(&self.buffer[self.start..self.start + count])?;
        self.start = (self.start + count) % PIPE_BYTES;
        self.length -= count;
        Ok(Step::Moved(count))
    }

    /// Lets `copy` fill free room, at most `limit` bytes, which must not be zero. Nothing is added if
    /// it fails.
    pub fn write(
        &mut self,
        limit: usize,
        copy: impl FnOnce(&mut [u8]) -> Result<(), Error>,
    ) -> Result<Step, Error> {
        if self.readers == 0 {
            return Ok(Step::OtherEndClosed);
        }
        let end = (self.start + self.length) % PIPE_BYTES;
        let count = limit.min(PIPE_BYTES - self.length).min(PIPE_BYTES - end);
        if count == 0 {
            return Ok(Step::MustWait);
        }
        copy(&mut self.buffer[end..end + count])?;
        self.length += count;
        Ok(Step::Moved(count))
    }

    /// Whether [`Self::read`] wouldn't have to wait.
    pub fn is_readable(&self) -> bool {
        self.length > 0 || self.writers == 0
    }

    /// Whether [`Self::write`] wouldn't have to wait.
    pub fn is_writable(&self) -> bool {
        self.length < PIPE_BYTES || self.readers == 0
    }

    /// Whether nobody has this end.
    pub fn is_closed(&self, end: End) -> bool {
        match end {
            End::Reader => self.readers == 0,
            End::Writer => self.writers == 0,
        }
    }

    fn references(&mut self, end: End) -> &mut usize {
        match end {
            End::Reader => &mut self.readers,
            End::Writer => &mut self.writers,
        }
    }
}

pub struct PipeTable([Option<Pipe>; CAPACITY]);

impl PipeTable {
    pub const EMPTY: Self = Self([const { None }; CAPACITY]);

    pub fn has_room(&self, has_reserve: bool) -> bool {
        let free = self.0.iter().filter(|entry| entry.is_none()).count();
        free > if has_reserve { 0 } else { RESERVED }
    }

    /// Adds an empty pipe with one reference to each end. `buffer` must have [`PIPE_BYTES`] bytes.
    /// Gives it back if there are too many pipes.
    pub fn insert(&mut self, buffer: Vec<u8>, has_reserve: bool) -> Result<PipeId, Vec<u8>> {
        assert!(buffer.len() == PIPE_BYTES, "the buffer has the wrong size");
        if !self.has_room(has_reserve) {
            return Err(buffer);
        }
        let Some(free) = self.0.iter().position(Option::is_none) else { return Err(buffer) };
        self.0[free] = Some(Pipe { buffer, start: 0, length: 0, readers: 1, writers: 1 });
        Ok(PipeId(free as u8))
    }

    pub fn get(&mut self, id: PipeId) -> &mut Pipe {
        self.0[id.index()].as_mut().expect("a reference keeps its pipe")
    }

    pub fn retain(&mut self, id: PipeId, end: End) {
        *self.get(id).references(end) += 1;
    }

    /// Returns the buffer if this was the last reference to either end.
    pub fn release(&mut self, id: PipeId, end: End) -> Option<Vec<u8>> {
        let pipe = self.get(id);
        *pipe.references(end) -= 1;
        if pipe.readers + pipe.writers > 0 {
            return None;
        }
        self.0[id.index()].take().map(|pipe| pipe.buffer)
    }

    pub fn count(&self) -> usize {
        self.0.iter().flatten().count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use random::Random;
    use std::collections::VecDeque;

    fn table() -> (PipeTable, PipeId) {
        let mut table = PipeTable::EMPTY;
        let id = table.insert(vec![0; PIPE_BYTES], true).unwrap();
        (table, id)
    }

    fn write(pipe: &mut Pipe, bytes: &[u8]) -> Step {
        pipe.write(bytes.len(), |room| {
            room.copy_from_slice(&bytes[..room.len()]);
            Ok(())
        })
        .unwrap()
    }

    fn read(pipe: &mut Pipe, limit: usize) -> (Step, Vec<u8>) {
        let mut taken = Vec::new();
        let step = pipe.read(limit, |bytes| {
            taken.extend(bytes);
            Ok(())
        });
        (step.unwrap(), taken)
    }

    #[test]
    fn random_transfers_keep_every_byte_in_order() {
        let (mut table, id) = table();
        let pipe = table.get(id);
        let mut random = Random::new(7);
        let mut expected = VecDeque::new();
        let mut waits = [0; 2];
        for round in 0..4000_u32 {
            // Runs of writes and of reads, so that the pipe gets full and empty.
            let limit = 1 + random.below(5000) as usize;
            if round / 16 % 2 == 0 {
                let bytes: Vec<u8> = (0..limit).map(|_| random.next_number() as u8).collect();
                match write(pipe, &bytes) {
                    Step::Moved(count) => expected.extend(&bytes[..count]),
                    step => {
                        assert_eq!((step, expected.len()), (Step::MustWait, PIPE_BYTES));
                        waits[0] += 1;
                    }
                }
            } else {
                match read(pipe, limit) {
                    (Step::Moved(count), bytes) => {
                        assert_eq!(bytes, expected.drain(..count).collect::<Vec<_>>());
                    }
                    (step, _) => {
                        assert_eq!((step, expected.len()), (Step::MustWait, 0));
                        waits[1] += 1;
                    }
                }
            }
            assert_eq!(pipe.is_readable(), !expected.is_empty());
            assert_eq!(pipe.is_writable(), expected.len() < PIPE_BYTES);
        }
        assert!(waits.iter().all(|&count| count > 10), "{waits:?}");
    }

    #[test]
    fn a_copy_that_fails_changes_nothing() {
        let (mut table, id) = table();
        let pipe = table.get(id);
        assert_eq!(pipe.write(3, |_| Err(Error::BadAddress)), Err(Error::BadAddress));
        assert!(!pipe.is_readable());
        write(pipe, b"abc");
        assert_eq!(pipe.read(2, |_| Err(Error::BadAddress)), Err(Error::BadAddress));
        assert_eq!(read(pipe, 9), (Step::Moved(3), b"abc".to_vec()));
    }

    #[test]
    fn what_is_left_can_be_read_after_the_last_writer_has_gone() {
        let (mut table, id) = table();
        table.retain(id, End::Writer);
        write(table.get(id), b"ab");
        assert_eq!(table.release(id, End::Writer), None);
        assert_eq!(read(table.get(id), 1), (Step::Moved(1), b"a".to_vec()));
        assert_eq!(table.release(id, End::Writer), None);
        assert_eq!(read(table.get(id), 9), (Step::Moved(1), b"b".to_vec()));
        assert!(table.get(id).is_readable());
        assert_eq!(read(table.get(id), 9).0, Step::OtherEndClosed);
        assert_eq!(table.release(id, End::Reader).map(|buffer| buffer.len()), Some(PIPE_BYTES));
        assert_eq!(table.count(), 0);
    }

    #[test]
    fn nothing_can_be_written_without_a_reader() {
        let (mut table, id) = table();
        table.retain(id, End::Reader);
        table.release(id, End::Reader);
        assert_eq!(write(table.get(id), b"ab"), Step::Moved(2));
        while write(table.get(id), &[0; 1000]) != Step::MustWait {}
        assert!(!table.get(id).is_writable());
        table.release(id, End::Reader);
        assert!(table.get(id).is_writable());
        assert_eq!(write(table.get(id), b"ab"), Step::OtherEndClosed);
        assert!(table.release(id, End::Writer).is_some());
    }

    #[test]
    fn a_full_table_gives_the_buffer_back() {
        let mut table = PipeTable::EMPTY;
        let new = |table: &mut PipeTable| table.insert(vec![0; PIPE_BYTES], true);
        let pipes: Vec<_> = (0..CAPACITY).map(|_| new(&mut table).unwrap()).collect();
        assert!(!table.has_room(true));
        assert!(new(&mut table).is_err());
        table.release(pipes[5], End::Reader);
        assert!(new(&mut table).is_err(), "the writer is still there");
        table.release(pipes[5], End::Writer);
        assert_eq!(new(&mut table), Ok(pipes[5]));
    }

    #[test]
    fn the_last_places_are_kept_back() {
        let mut table = PipeTable::EMPTY;
        for _ in 0..CAPACITY - RESERVED {
            table.insert(vec![0; PIPE_BYTES], false).unwrap();
        }
        assert!(!table.has_room(false));
        assert!(table.insert(vec![0; PIPE_BYTES], false).is_err());
        for _ in 0..RESERVED {
            table.insert(vec![0; PIPE_BYTES], true).unwrap();
        }
    }
}
