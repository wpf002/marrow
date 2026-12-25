//! Where received frames wait for a reader. The card gets its own buffers back at once, so a slow
//! reader costs frames but never stops the card.

use super::dma::DmaBuffer;
use super::network::LARGEST_FRAME;
use alloc::boxed::Box;
use alloc::vec;

pub const CAPACITY: usize = 256;

/// Takes all its memory when it is made.
pub struct FrameQueue {
    bytes: Box<[u8]>,
    lengths: [usize; CAPACITY],
    first: usize,
    count: usize,
}

impl FrameQueue {
    /// Copies a frame out of a card's buffer. Returns false if the queue is full. The length must be
    /// at most [`LARGEST_FRAME`].
    pub fn push(&mut self, source: &DmaBuffer, offset: usize, length: usize) -> bool {
        if self.count == CAPACITY {
            return false;
        }
        let index = (self.first + self.count) % CAPACITY;
        source.copy_to(offset, &mut self.bytes[index * LARGEST_FRAME..][..length]);
        self.lengths[index] = length;
        self.count += 1;
        true
    }

    /// Copies the oldest frame to `target` and returns its length.
    pub fn pop(&mut self, target: &mut [u8; LARGEST_FRAME]) -> Option<usize> {
        if self.count == 0 {
            return None;
        }
        let length = self.lengths[self.first];
        target[..length].copy_from_slice(&self.bytes[self.first * LARGEST_FRAME..][..length]);
        self.first = (self.first + 1) % CAPACITY;
        self.count -= 1;
        Some(length)
    }
}

impl Default for FrameQueue {
    fn default() -> Self {
        let bytes = vec![0; CAPACITY * LARGEST_FRAME].into();
        Self { bytes, lengths: [0; CAPACITY], first: 0, count: 0 }
    }
}

#[cfg(target_os = "none")]
pub use shared::ReceivedFrames;

#[cfg(target_os = "none")]
mod shared {
    use super::FrameQueue;
    use crate::drivers::dma::DmaBuffer;
    use crate::drivers::network::{HEADER_SIZE, LARGEST_FRAME, NetworkCounters};
    use crate::sync::SpinLock;
    use crate::task::WaitQueue;
    use core::sync::atomic::{AtomicU64, Ordering};
    use core::time::Duration;

    /// The queue between a card's thread and those who read, with the counters.
    pub struct ReceivedFrames {
        queue: SpinLock<FrameQueue>,
        readers: WaitQueue,
        received: AtomicU64,
        dropped: AtomicU64,
        malformed: AtomicU64,
    }

    impl Default for ReceivedFrames {
        fn default() -> Self {
            Self {
                queue: SpinLock::new(FrameQueue::default()),
                readers: WaitQueue::new(),
                received: AtomicU64::new(0),
                dropped: AtomicU64::new(0),
                malformed: AtomicU64::new(0),
            }
        }
    }

    impl ReceivedFrames {
        /// Takes a frame out of a buffer that is the kernel's again. The length is what the card
        /// says.
        pub fn accept(&self, source: &DmaBuffer, offset: usize, length: usize) {
            if !(HEADER_SIZE..=LARGEST_FRAME).contains(&length) {
                self.reject();
            } else if self.queue.lock().push(source, offset, length) {
                self.received.fetch_add(1, Ordering::Relaxed);
                self.readers.wake_one();
            } else {
                self.add_dropped(1);
            }
        }

        /// Counts a frame that the card calls broken.
        pub fn reject(&self) {
            self.malformed.fetch_add(1, Ordering::Relaxed);
        }

        pub fn add_dropped(&self, count: u64) {
            self.dropped.fetch_add(count, Ordering::Relaxed);
        }

        pub fn receive(
            &self,
            buffer: &mut [u8; LARGEST_FRAME],
            timeout: Duration,
        ) -> Option<usize> {
            let mut length = None;
            self.readers.wait_until_timeout(timeout, || {
                length = self.queue.lock().pop(buffer);
                length.is_some()
            });
            length
        }

        pub fn counters(&self, sent: u64) -> NetworkCounters {
            NetworkCounters {
                sent,
                received: self.received.load(Ordering::Relaxed),
                dropped: self.dropped.load(Ordering::Relaxed),
                malformed: self.malformed.load(Ordering::Relaxed),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::dma::{AddressWidth, PAGE_SIZE};

    #[test]
    fn frames_come_out_whole_and_in_order_until_the_queue_is_full() {
        let mut source = DmaBuffer::allocate(PAGE_SIZE, AddressWidth::Bits64).unwrap();
        let mut queue = FrameQueue::default();
        let mut target = [0; LARGEST_FRAME];
        for round in 0..3 {
            for number in 0..CAPACITY {
                source.write(4, number as u8);
                source.write(5, round);
                assert!(queue.push(&source, 4, 14 + number));
            }
            assert!(!queue.push(&source, 4, 14));
            for number in 0..CAPACITY {
                assert_eq!(queue.pop(&mut target), Some(14 + number));
                assert_eq!(target[..3], [number as u8, round, 0]);
                // Leaves the start of the queue in the middle of its memory.
                if number == 99 {
                    assert!(queue.push(&source, 4, LARGEST_FRAME));
                }
            }
            assert_eq!(queue.pop(&mut target), Some(LARGEST_FRAME));
            assert_eq!(queue.pop(&mut target), None);
        }
    }
}
