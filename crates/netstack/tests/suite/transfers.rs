//! Connections that move data in both directions at once, over good and bad links.

use std::time::Duration;

use crate::link::{Faults, Link, OWN, PEER, milliseconds, seconds};
use abi::{Error, SYSTEM_USER, SocketAddress};
use netstack::{ConnectionId, ListenerId, Stack, Step};
use random::Random;

const PORT: u16 = 80;

/// What the byte at a position of a stream is.
fn byte(stream: usize, position: usize) -> u8 {
    (position * 31 + position / 251 + stream * 101) as u8
}

/// A program at one end of a connection.
struct End {
    stack: usize,
    id: ConnectionId,
    stream: usize,
    size: usize,
    written: usize,
    read: usize,
    has_ended: bool,
}

impl End {
    fn new(stack: usize, id: ConnectionId, stream: usize, size: usize) -> Self {
        Self { stack, id, stream, size, written: 0, read: 0, has_ended: false }
    }

    fn write(&mut self, stack: &mut Stack, now: Duration, limit: usize) {
        if self.written == self.size {
            return;
        }
        let limit = limit.min(self.size - self.written);
        let (start, stream) = (self.written, self.stream);
        let step = stack.write(self.id, limit, now, |target| {
            for (index, place) in target.iter_mut().enumerate() {
                *place = byte(stream, start + index);
            }
            Ok(())
        });
        match step.expect("the connection is lost") {
            Step::Moved(count) => self.written += count,
            Step::MustWait => assert!(!stack.is_writable(self.id)),
            Step::Ended => panic!("a write has no end"),
        }
        if self.written == self.size {
            stack.shut_down(self.id, now).unwrap();
        }
    }

    fn read(&mut self, stack: &mut Stack, now: Duration, limit: usize) {
        let (start, stream) = (self.read, self.stream ^ 1);
        let step = stack.read(self.id, limit, now, |bytes| {
            for (index, found) in bytes.iter().enumerate() {
                assert_eq!(*found, byte(stream, start + index), "at {}", start + index);
            }
            Ok(())
        });
        match step.expect("the connection is lost") {
            Step::Moved(count) => self.read += count,
            Step::MustWait => assert!(!stack.is_readable(self.id)),
            Step::Ended => self.has_ended = true,
        }
    }

    fn is_done(&self) -> bool {
        self.has_ended && self.written == self.size
    }
}

fn listen(stack: &mut Stack) -> ListenerId {
    stack.listen(SYSTEM_USER, SocketAddress::new([0; 4], PORT), 4).unwrap()
}

/// Connects from the first stack to `address`, which is one of stack `server`.
fn open(link: &mut Link, server: usize, address: [u8; 4], sizes: [usize; 2]) -> [End; 2] {
    let listener = listen(&mut link.stacks[server]);
    let now = link.now();
    let client =
        link.stacks[0].connect(SYSTEM_USER, SocketAddress::new(address, PORT), now).unwrap();
    let end = now + seconds(170);
    let mut accepted = None;
    while accepted.is_none() || !link.stacks[0].is_open(client).unwrap() {
        accepted = accepted.or_else(|| link.stacks[server].accept(listener));
        assert!(link.step(end) || accepted.is_some(), "nobody connects");
    }
    let (accepted, peer) = accepted.unwrap();
    assert_eq!(link.stacks[0].addresses(client).local, peer.to_bits());
    let now = link.now();
    link.stacks[server].close_listener(listener, now);
    [End::new(0, client, 0, sizes[0]), End::new(server, accepted, 1, sizes[1])]
}

/// Runs both programs until each has everything. They pause now and then if `random` is there.
fn transfer(link: &mut Link, ends: &mut [End; 2], mut random: Option<Random>) {
    let end = link.now() + seconds(3 * 3600);
    let mut pauses = [Duration::ZERO; 4];
    for end in ends.iter().filter(|end| end.size == 0) {
        link.stacks[end.stack].shut_down(end.id, link.now()).unwrap();
    }
    while !ends.iter().all(End::is_done) {
        let now = link.now();
        let mut did_move = false;
        for (index, end) in ends.iter_mut().enumerate() {
            let stack = &mut link.stacks[end.stack];
            let before = (end.written, end.read, end.has_ended);
            let mut limits = [usize::MAX; 2];
            for (kind, limit) in limits.iter_mut().enumerate() {
                if let Some(random) = &mut random {
                    let pause = &mut pauses[2 * index + kind];
                    *limit = if *pause > now { 0 } else { 1 + random.below(9000) as usize };
                    if *pause <= now && random.below(20) == 0 {
                        *pause = now + milliseconds(random.below(3000));
                    }
                }
            }
            if limits[0] > 0 {
                end.write(stack, now, limits[0]);
            }
            if limits[1] > 0 {
                end.read(stack, now, limits[1]);
            }
            did_move |= before != (end.written, end.read, end.has_ended);
        }
        // A program that got something done goes on at once, so the clock measures the stacks alone.
        if did_move {
            link.settle();
            continue;
        }
        let pause = pauses.iter().copied().filter(|pause| *pause > now).min();
        assert!(link.step(pause.unwrap_or(end).min(now + seconds(1))), "time stands still");
        assert!(link.now() < end, "the transfer takes too long");
    }
}

fn close(link: &mut Link, ends: &[End; 2]) {
    for end in ends {
        assert_eq!(end.written, end.size);
        let now = link.now();
        link.stacks[end.stack].close_connection(end.id, now);
    }
    assert!(ends[0].read == ends[1].size && ends[1].read == ends[0].size);
    link.run(seconds(200));
    let now = link.now();
    for stack in &link.stacks {
        let status = stack.status(now);
        assert_eq!((status.connections, status.listeners, status.half_open), (0, 0, 0));
        assert_eq!(stack.next_deadline(now), None);
    }
}

#[test]
fn a_good_link_loses_nothing_and_sends_nothing_twice() {
    for sizes in [[0, 0], [1, 0], [0, 1460], [1461, 100_000], [500_000, 300_000]] {
        let mut link = Link::new(1);
        let mut ends = open(&mut link, 1, PEER, sizes);
        transfer(&mut link, &mut ends, None);
        close(&mut link, &ends);
        for (sender, size) in sizes.into_iter().enumerate() {
            let segments = link.frames(sender).filter(|frame| frame[12..14] == [8, 0]);
            let data: usize = segments
                .map(|frame| {
                    let total = usize::from(u16::from_be_bytes([frame[16], frame[17]]));
                    total - 20 - usize::from(frame[46] >> 4) * 4
                })
                .sum();
            assert_eq!(data, size);
        }
    }
}

#[test]
fn a_machine_can_talk_to_itself() {
    for address in [[127, 0, 0, 1], OWN] {
        let mut link = Link::new(2);
        let mut ends = open(&mut link, 0, address, [600_000, 700_000]);
        transfer(&mut link, &mut ends, Some(Random::new(5)));
        assert!(link.now() < seconds(1000));
        close(&mut link, &ends);
        assert_eq!(link.frames(0).count(), 0);
    }
}

#[test]
fn bad_links_lose_no_byte_and_no_connection() {
    let mut random = Random::new(99);
    for seed in 0..150 {
        let mut link = Link::new(seed);
        link.faults = Faults {
            lost: random.below(200),
            repeated: random.below(100),
            damaged: random.below(100),
            delay: random.below(4) * random.below(100),
        };
        let mut size = || (random.below(6) * random.below(60_000)) as usize;
        let sizes = [size(), size()];
        let mut ends = open(&mut link, 1, PEER, sizes);
        let pauses = (seed % 3 > 0).then(|| Random::new(u64::from(seed) + 1));
        transfer(&mut link, &mut ends, pauses);
        close(&mut link, &ends);
    }
}

#[test]
fn a_connection_survives_a_link_that_is_gone_for_less_than_two_minutes() {
    for gone in [10, 110, 130] {
        let mut link = Link::new(3);
        let mut ends = open(&mut link, 1, PEER, [200_000, 0]);
        let now = link.now();
        ends[0].write(&mut link.stacks[0], now, usize::MAX);
        link.settle();
        for stack in &mut link.stacks {
            stack.set_link(false, now);
        }
        ends[0].read(&mut link.stacks[0], now, 1);
        ends[1].read(&mut link.stacks[1], now, usize::MAX);
        ends[0].write(&mut link.stacks[0], now, usize::MAX);
        link.run(seconds(gone));
        let now = link.now();
        for stack in &mut link.stacks {
            stack.set_link(true, now);
        }
        if gone > 120 {
            let step = link.stacks[0].read(ends[0].id, 1, now, |_| Ok(()));
            assert_eq!(step, Err(Error::TimedOut));
            continue;
        }
        transfer(&mut link, &mut ends, None);
        let time = link.now() - now;
        assert!(time < seconds(1), "{time:?} after {gone} seconds");
        close(&mut link, &ends);
    }
}
