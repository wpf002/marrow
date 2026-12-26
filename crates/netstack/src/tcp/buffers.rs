//! What a connection keeps of both directions.

use alloc::vec;
use alloc::vec::Vec;

pub(crate) const SEND_BYTES: usize = 16 * 1024;
pub(crate) const RECEIVE_BYTES: usize = 32 * 1024;
/// Pieces that may lie after a gap.
const PIECES: usize = 8;

/// Bytes that begin anywhere in the memory and go on at its start. The default one has no memory.
#[derive(Default)]
struct Ring {
    bytes: Vec<u8>,
    start: usize,
    /// Bytes from the start on without a gap.
    length: usize,
}

impl Ring {
    fn new(size: usize) -> Self {
        Self { bytes: vec![0; size], start: 0, length: 0 }
    }

    fn room(&self) -> usize {
        self.bytes.len() - self.length
    }

    /// The place in memory of what is `offset` bytes after the start.
    fn place(&self, offset: usize) -> usize {
        (self.start + offset) % self.bytes.len()
    }

    /// `offset` and the data must end within the size of the ring.
    fn write(&mut self, offset: usize, data: &[u8]) {
        let place = self.place(offset);
        let (first, second) = data.split_at(data.len().min(self.bytes.len() - place));
        self.bytes[place..place + first.len()].copy_from_slice(first);
        self.bytes[..second.len()].copy_from_slice(second);
    }

    fn read(&self, offset: usize, target: &mut [u8]) {
        let place = self.place(offset);
        let split = target.len().min(self.bytes.len() - place);
        let (first, second) = target.split_at_mut(split);
        first.copy_from_slice(&self.bytes[place..place + first.len()]);
        second.copy_from_slice(&self.bytes[..second.len()]);
    }

    fn drop_front(&mut self, count: usize) {
        let count = count.min(self.length);
        self.start = self.place(count);
        self.length -= count;
    }

    fn clear(&mut self) {
        self.start = 0;
        self.length = 0;
    }
}

/// Bytes that the peer hasn't acknowledged, and those that weren't sent yet.
#[derive(Default)]
pub(crate) struct SendBuffer(Ring);

impl SendBuffer {
    pub fn new() -> Self {
        Self(Ring::new(SEND_BYTES))
    }

    pub fn length(&self) -> usize {
        self.0.length
    }

    pub fn has_room(&self) -> bool {
        self.0.room() > 0
    }

    /// Lets `copy` fill at most `limit` bytes of the free room, as much of it as lies in one piece.
    pub fn append<E>(
        &mut self,
        limit: usize,
        copy: impl FnOnce(&mut [u8]) -> Result<(), E>,
    ) -> Result<usize, E> {
        let ring = &mut self.0;
        let place = ring.place(ring.length);
        let count = limit.min(ring.room()).min(ring.bytes.len() - place);
        copy(&mut ring.bytes[place..place + count])?;
        ring.length += count;
        Ok(count)
    }

    pub fn read(&self, offset: usize, target: &mut [u8]) {
        self.0.read(offset, target);
    }

    pub fn drop_front(&mut self, count: usize) {
        self.0.drop_front(count);
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// Bytes from the peer that no program has read, with those that came too early.
#[derive(Default)]
pub(crate) struct ReceiveBuffer {
    ring: Ring,
    /// Starts and ends of what came too early, counted from the next expected byte. Sorted, and
    /// with a gap before each.
    pieces: Vec<(usize, usize)>,
}

impl ReceiveBuffer {
    pub fn new() -> Self {
        Self { ring: Ring::new(RECEIVE_BYTES), pieces: Vec::with_capacity(PIECES + 1) }
    }

    /// Bytes that can be read.
    pub fn length(&self) -> usize {
        self.ring.length
    }

    pub fn room(&self) -> usize {
        self.ring.room()
    }

    pub fn has_gaps(&self) -> bool {
        !self.pieces.is_empty()
    }

    /// Where the last piece ends, counted from the next expected byte.
    pub fn end(&self) -> usize {
        self.pieces.last().map_or(0, |piece| piece.1)
    }

    /// Adds data that lies `offset` bytes after the next expected one. Gives the number of bytes
    /// that can now be read in addition, or `None` if there are too many gaps to keep the data.
    /// What doesn't fit is left out.
    pub fn insert(&mut self, offset: usize, data: &[u8]) -> Option<usize> {
        let room = self.ring.room().saturating_sub(offset);
        let data = &data[..data.len().min(room)];
        if data.is_empty() {
            return Some(0);
        }
        let (mut start, mut end) = (offset, offset + data.len());
        let first = self.pieces.partition_point(|piece| piece.1 < start);
        let last = self.pieces.partition_point(|piece| piece.0 <= end);
        if first == last && self.pieces.len() >= PIECES && start > 0 {
            return None;
        }
        self.ring.write(self.ring.length + offset, data);
        for piece in self.pieces.drain(first..last) {
            start = start.min(piece.0);
            end = end.max(piece.1);
        }
        if start > 0 {
            self.pieces.insert(first, (start, end));
            return Some(0);
        }
        self.ring.length += end;
        for piece in &mut self.pieces {
            *piece = (piece.0 - end, piece.1 - end);
        }
        Some(end)
    }

    /// Gives `copy` at most `limit` of the oldest bytes, as many as lie in one piece. They stay if
    /// it fails.
    pub fn take<E>(
        &mut self,
        limit: usize,
        copy: impl FnOnce(&[u8]) -> Result<(), E>,
    ) -> Result<usize, E> {
        let place = self.ring.start;
        let count = limit.min(self.ring.length).min(self.ring.bytes.len() - place);
        copy(&self.ring.bytes[place..place + count])?;
        self.ring.drop_front(count);
        Ok(count)
    }

    pub fn clear(&mut self) {
        self.ring.clear();
        self.pieces.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use random::Random;

    #[test]
    fn pieces_in_any_order_give_the_bytes_in_order() {
        let mut random = Random::new(1);
        let byte = |position: usize| (position * 7 + position / 256) as u8;
        let mut buffer = ReceiveBuffer::new();
        let (mut expected, mut read, mut refused) = (0, 0, 0);
        while read < 1_000_000 {
            let offset = random.below(3) as usize * random.below(20_000) as usize;
            let length = random.below(1460) as usize;
            let data: Vec<u8> = (0..length).map(|index| byte(expected + offset + index)).collect();
            match buffer.insert(offset, &data) {
                Some(count) => expected += count,
                None => refused += 1,
            }
            assert!(buffer.pieces.len() <= PIECES);
            assert!(buffer.pieces.iter().all(|piece| piece.0 > 0 && piece.0 < piece.1));
            assert!(buffer.pieces.windows(2).all(|pair| pair[0].1 < pair[1].0));
            assert!(buffer.length() + buffer.end() <= RECEIVE_BYTES);
            let limit = random.below(3000) as usize;
            let check = |bytes: &[u8]| {
                let is_right =
                    bytes.iter().enumerate().all(|(index, found)| *found == byte(read + index));
                if is_right { Ok(()) } else { Err(read) }
            };
            read += buffer.take(limit, check).unwrap();
            assert_eq!(read + buffer.length(), expected);
        }
        assert!(refused > 0);
    }

    #[test]
    fn bytes_stay_if_nobody_takes_them() {
        let mut buffer = ReceiveBuffer::new();
        assert_eq!(buffer.insert(0, b"abc"), Some(3));
        assert_eq!(buffer.take(2, |_| Err(())), Err(()));
        assert_eq!(buffer.take(2, |bytes| if bytes == b"ab" { Ok(()) } else { Err(()) }), Ok(2));
        let mut output = SendBuffer::new();
        assert_eq!(output.append(5, |_| Err(())), Err(()));
        assert_eq!(output.length(), 0);
        assert_eq!(output.append(usize::MAX, |_| Ok::<_, ()>(())), Ok(SEND_BYTES));
        assert!(!output.has_room());
    }
}
