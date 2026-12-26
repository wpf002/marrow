//! Channels: two queues of messages, one for each direction.

use abi::limits::{CHANNEL_MESSAGES, CHANNELS, MESSAGE_BYTES};
use abi::{Error, Readiness};

/// One end of a channel. Whoever has one holds a reference to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelEnd {
    channel: u8,
    side: u8,
}

impl ChannelEnd {
    fn other(self) -> Self {
        Self { side: 1 - self.side, ..self }
    }
}

struct Message<Attached> {
    bytes: [u8; MESSAGE_BYTES],
    length: usize,
    attached: Option<Attached>,
}

/// The messages that one end hasn't received yet.
struct Queue<Attached> {
    messages: [Message<Attached>; CHANNEL_MESSAGES],
    start: usize,
    length: usize,
}

impl<Attached> Queue<Attached> {
    const EMPTY: Self = Self {
        messages: [const { Message { bytes: [0; MESSAGE_BYTES], length: 0, attached: None } };
            CHANNEL_MESSAGES],
        start: 0,
        length: 0,
    };

    fn drop_oldest(&mut self) -> Option<Attached> {
        let attached = self.messages[self.start].attached.take();
        self.start = (self.start + 1) % CHANNEL_MESSAGES;
        self.length -= 1;
        attached
    }
}

struct Channel<Attached> {
    references: [usize; 2],
    /// For each end, what it can receive.
    queues: [Queue<Attached>; 2],
}

/// All channels. `Attached` is a reference to what a message carries.
pub struct ChannelTable<Attached>([Channel<Attached>; CHANNELS]);

impl<Attached: Copy> ChannelTable<Attached> {
    pub const EMPTY: Self = Self(
        [const { Channel { references: [0; 2], queues: [const { Queue::EMPTY }; 2] } }; CHANNELS],
    );

    /// Makes a channel and returns its ends, each with one reference.
    pub fn insert(&mut self) -> Result<[ChannelEnd; 2], Error> {
        let free = self.0.iter().position(|channel| channel.references == [0; 2]);
        let index = free.ok_or(Error::LimitReached)?;
        self.0[index].references = [1; 2];
        Ok([0, 1].map(|side| ChannelEnd { channel: index as u8, side }))
    }

    fn references(&mut self, end: ChannelEnd) -> &mut usize {
        &mut self.0[usize::from(end.channel)].references[usize::from(end.side)]
    }

    fn queue(&mut self, end: ChannelEnd) -> &mut Queue<Attached> {
        &mut self.0[usize::from(end.channel)].queues[usize::from(end.side)]
    }

    pub fn retain(&mut self, end: ChannelEnd) {
        *self.references(end) += 1;
    }

    pub fn release(&mut self, end: ChannelEnd) {
        *self.references(end) -= 1;
    }

    /// Takes a message away that nobody can receive any more. To be called after [`Self::release`]
    /// until it returns `None`. The outer value says that there was one.
    pub fn take_unreceivable(&mut self, end: ChannelEnd) -> Option<Option<Attached>> {
        if *self.references(end) > 0 || self.queue(end).length == 0 {
            return None;
        }
        Some(self.queue(end).drop_oldest())
    }

    /// `message` has 1 to [`MESSAGE_BYTES`] bytes.
    pub fn send(
        &mut self,
        end: ChannelEnd,
        message: &[u8],
        attached: Option<Attached>,
    ) -> Result<(), Error> {
        if *self.references(end.other()) == 0 {
            return Err(Error::BrokenPipe);
        }
        let queue = self.queue(end.other());
        if queue.length == CHANNEL_MESSAGES {
            return Err(Error::WouldBlock);
        }
        let place = &mut queue.messages[(queue.start + queue.length) % CHANNEL_MESSAGES];
        place.bytes[..message.len()].copy_from_slice(message);
        place.length = message.len();
        place.attached = attached;
        queue.length += 1;
        Ok(())
    }

    /// Lets `take` have the oldest message, which stays if that fails. The caller gets the reference to
    /// what it carries.
    pub fn receive(
        &mut self,
        end: ChannelEnd,
        take: impl FnOnce(&[u8], bool) -> Result<(), Error>,
    ) -> Result<(usize, Option<Attached>), Error> {
        let is_open = *self.references(end.other()) > 0;
        let queue = self.queue(end);
        if queue.length == 0 {
            return Err(if is_open { Error::WouldBlock } else { Error::BrokenPipe });
        }
        let message = &queue.messages[queue.start];
        let length = message.length;
        take(&message.bytes[..length], message.attached.is_some())?;
        Ok((length, queue.drop_oldest()))
    }

    pub fn readiness(&mut self, end: ChannelEnd) -> Readiness {
        let is_closed = *self.references(end.other()) == 0;
        let mut ready = if is_closed {
            Readiness::READABLE | Readiness::WRITABLE | Readiness::CLOSED
        } else {
            Readiness::NONE
        };
        if self.queue(end).length > 0 {
            ready = ready | Readiness::READABLE;
        }
        if self.queue(end.other()).length < CHANNEL_MESSAGES {
            ready = ready | Readiness::WRITABLE;
        }
        ready
    }

    pub fn count(&self) -> usize {
        self.0.iter().filter(|channel| channel.references != [0; 2]).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receive(
        table: &mut ChannelTable<u32>,
        end: ChannelEnd,
    ) -> Result<(Vec<u8>, Option<u32>), Error> {
        let mut message = Vec::new();
        let (length, attached) = table.receive(end, |bytes, has_attached| {
            message.extend(bytes);
            message.push(has_attached.into());
            Ok(())
        })?;
        assert_eq!(message.pop(), Some(attached.is_some().into()));
        assert_eq!(message.len(), length);
        Ok((message, attached))
    }

    #[test]
    fn messages_arrive_whole_and_in_order_in_both_directions() {
        let mut table = Box::new(ChannelTable::EMPTY);
        let [first, second] = table.insert().unwrap();
        for round in 0..5_u8 {
            for (from, to) in [(first, second), (second, first)] {
                for number in 0..CHANNEL_MESSAGES as u8 {
                    let message = [round ^ number; MESSAGE_BYTES];
                    let attached = (number % 2 == 0).then_some(number.into());
                    table.send(from, &message[..1 + usize::from(number)], attached).unwrap();
                }
                assert_eq!(table.send(from, &[1], Some(9)), Err(Error::WouldBlock));
                assert!(!table.readiness(from).contains(Readiness::WRITABLE));
                for number in 0..CHANNEL_MESSAGES as u8 {
                    let expected = vec![round ^ number; 1 + usize::from(number)];
                    let attached = (number % 2 == 0).then_some(number.into());
                    assert_eq!(receive(&mut table, to), Ok((expected, attached)));
                }
                assert_eq!(receive(&mut table, to), Err(Error::WouldBlock));
                assert_eq!(table.readiness(to), Readiness::WRITABLE);
            }
        }
    }

    #[test]
    fn a_message_stays_if_it_cannot_be_taken() {
        let mut table = Box::new(ChannelTable::<u32>::EMPTY);
        let [first, second] = table.insert().unwrap();
        table.send(first, b"text", Some(5)).unwrap();
        let refused = table.receive(second, |_, _| Err(Error::LimitReached));
        assert_eq!(refused, Err(Error::LimitReached));
        assert_eq!(receive(&mut table, second), Ok((b"text".to_vec(), Some(5))));
    }

    #[test]
    fn the_end_of_one_side_lets_the_other_read_what_is_left() {
        let mut table = Box::new(ChannelTable::EMPTY);
        let [first, second] = table.insert().unwrap();
        table.send(first, b"last", Some(1)).unwrap();
        table.send(second, b"lost", Some(2)).unwrap();
        table.retain(first);
        table.release(first);
        assert_eq!(table.take_unreceivable(first), None, "somebody still has this end");
        table.release(first);
        assert_eq!(table.take_unreceivable(first), Some(Some(2)));
        assert_eq!(table.take_unreceivable(first), None);
        assert!(table.readiness(second).contains(Readiness::CLOSED | Readiness::READABLE));
        assert_eq!(table.send(second, b"x", None), Err(Error::BrokenPipe));
        assert_eq!(receive(&mut table, second), Ok((b"last".to_vec(), Some(1))));
        assert_eq!(receive(&mut table, second), Err(Error::BrokenPipe));
        assert_eq!(table.count(), 1);
        table.release(second);
        assert_eq!(table.count(), 0);
        for _ in 0..CHANNELS {
            table.insert().unwrap();
        }
        assert_eq!(table.insert(), Err(Error::LimitReached));
    }
}
