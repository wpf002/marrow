//! A link between two stacks with a clock of its own, which can lose, repeat, reorder, delay and
//! damage frames.

use std::collections::BTreeMap;
use std::time::Duration;

use abi::RawNetworkConfiguration;
use netstack::{LARGEST_FRAME, Stack};
use random::Random;

pub const OWN: [u8; 4] = [10, 0, 0, 1];
pub const PEER: [u8; 4] = [10, 0, 0, 2];

pub const fn milliseconds(count: u64) -> Duration {
    Duration::from_millis(count)
}

pub const fn seconds(count: u64) -> Duration {
    Duration::from_secs(count)
}

pub fn static_configuration(address: [u8; 4]) -> RawNetworkConfiguration {
    RawNetworkConfiguration { mode: 2, prefix_length: 24, address, ..Default::default() }
}

/// How bad a link is, each in thousandths of the frames.
#[derive(Clone, Copy, Default)]
pub struct Faults {
    pub lost: u64,
    pub repeated: u64,
    pub damaged: u64,
    /// The longest delay in milliseconds. Frames overtake each other because of it.
    pub delay: u64,
}

pub struct Link {
    pub stacks: [Stack; 2],
    pub faults: Faults,
    now: Duration,
    random: Random,
    /// By the time of arrival and a number that makes each key unique.
    travelling: BTreeMap<(Duration, u64), (usize, Vec<u8>)>,
    /// What the stacks have sent, and when.
    sent: Vec<(usize, Duration, Vec<u8>)>,
}

impl Link {
    pub fn new(seed: u8) -> Self {
        let stacks = [OWN, PEER].map(|address| {
            let mut stack = Stack::new([seed ^ address[3] << 6; 32]);
            stack.attach_card([2, 0, 0, 0, 0, address[3]]);
            stack.set_link(true, Duration::ZERO);
            stack.configure(&static_configuration(address), Duration::ZERO).unwrap();
            stack
        });
        Self {
            stacks,
            faults: Faults::default(),
            now: Duration::ZERO,
            random: Random::new(u64::from(seed) * 0x1234_5678_9abc + 1),
            travelling: BTreeMap::new(),
            sent: Vec::new(),
        }
    }

    pub fn now(&self) -> Duration {
        self.now
    }

    pub fn frames(&self, sender: usize) -> impl Iterator<Item = &[u8]> {
        self.sent.iter().filter(move |sent| sent.0 == sender).map(|sent| sent.2.as_slice())
    }

    fn happens(&mut self, thousandths: u64) -> bool {
        self.random.below(1000) < thousandths
    }

    fn put(&mut self, sender: usize, frame: &[u8]) {
        self.sent.push((sender, self.now, frame.to_vec()));
        // ARP has no checksum and gives up after three requests, so it gets through.
        let is_arp = frame[12..14] == [8, 6];
        let faults = if is_arp { Faults::default() } else { self.faults };
        let copies = 1 + usize::from(self.happens(faults.repeated));
        for _ in 0..copies {
            if self.happens(faults.lost) {
                continue;
            }
            let mut frame = frame.to_vec();
            if self.happens(faults.damaged) {
                let place = self.random.below(frame.len() as u64) as usize;
                frame[place] ^= 1 << self.random.below(8);
            }
            let delay = milliseconds(self.random.below(faults.delay + 1));
            let number = self.travelling.last_key_value().map_or(0, |(key, _)| key.1) + 1;
            let number = number + self.random.next_number() % 1000 * 1_000_000;
            self.travelling.insert((self.now + delay, number), (1 - sender, frame));
        }
    }

    /// Lets both stacks do all they can at this moment.
    pub fn settle(&mut self) {
        /// More than any test needs at one moment.
        const MOST_FRAMES: usize = 10_000;
        let first = self.sent.len();
        loop {
            let mut did_work = false;
            for sender in 0..2 {
                let mut frame = [0; LARGEST_FRAME];
                while let Some(length) = self.stacks[sender].next_frame(self.now, &mut frame) {
                    self.put(sender, &frame[..length]);
                    assert!(self.sent.len() - first < MOST_FRAMES, "the stacks don't come to rest");
                    did_work = true;
                }
                while self.stacks[sender].deliver_loopback(self.now) {
                    did_work = true;
                }
            }
            while let Some(entry) = self.travelling.first_entry()
                && entry.key().0 <= self.now
            {
                let (receiver, frame) = entry.remove();
                self.stacks[receiver].receive_frame(&frame, self.now);
                did_work = true;
            }
            if !did_work {
                break;
            }
        }
        for stack in &self.stacks {
            let deadline = stack.next_deadline(self.now);
            assert!(deadline.is_none_or(|deadline| deadline > self.now), "a deadline is too early");
        }
    }

    /// Goes to the next moment at which something happens, but not past `end`. False if that is
    /// where the clock is now.
    pub fn step(&mut self, end: Duration) -> bool {
        self.settle();
        let deadlines = self.stacks.iter().filter_map(|stack| stack.next_deadline(self.now));
        let arrival = self.travelling.first_key_value().map(|(key, _)| key.0);
        let next = deadlines.chain(arrival).min().map_or(end, |next| next.min(end));
        let did_move = next > self.now;
        self.now = self.now.max(next);
        did_move
    }

    pub fn run(&mut self, time: Duration) {
        let end = self.now + time;
        while self.step(end) {}
        self.settle();
    }
}
