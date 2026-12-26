//! How much may be on its way at once (RFC 5681 and RFC 6582).

use super::sequence::Sequence;

const DUPLICATES_OF_LOSS: u32 = 3;
/// More than any window, so the sum of all additions can't overflow.
const LARGEST_WINDOW: u32 = 1 << 20;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Congestion {
    pub window: u32,
    threshold: u32,
    segment: u32,
    duplicates: u32,
    /// The end of what had been sent at the last loss. It follows the acknowledgements, so that it
    /// never lies half the circle behind them.
    recover: Sequence,
    is_recovering: bool,
}

impl Congestion {
    /// `was_lost`: the first segment had to be sent again.
    pub fn new(segment: u32, start: Sequence, was_lost: bool) -> Self {
        let window = if was_lost { segment } else { first_window(segment) };
        Self {
            window,
            threshold: LARGEST_WINDOW,
            segment,
            duplicates: 0,
            recover: start,
            is_recovering: false,
        }
    }

    /// `count` bytes up to `end` were acknowledged for the first time, and `in_flight` weren't yet.
    /// True if the first of those was lost as well.
    pub fn acknowledge(&mut self, count: u32, end: Sequence, in_flight: u32) -> bool {
        self.duplicates = 0;
        if self.is_recovering {
            if !end.is_before(self.recover) {
                self.is_recovering = false;
                self.window = self.threshold.min(in_flight.max(self.segment) + self.segment);
                return false;
            }
            let refill = if count >= self.segment { self.segment } else { 0 };
            self.window = (self.window.saturating_sub(count) + refill).max(self.segment);
            return true;
        }
        self.recover = self.recover.max(end.previous());
        let growth = if self.window < self.threshold {
            count.min(self.segment)
        } else {
            (self.segment * self.segment / self.window).max(1)
        };
        self.window = (self.window + growth).min(LARGEST_WINDOW);
        false
    }

    /// The same byte, `end`, was asked for again. True if it must have been lost.
    pub fn repeat(&mut self, end: Sequence, highest: Sequence) -> bool {
        self.duplicates = self.duplicates.saturating_add(1);
        if self.is_recovering {
            self.window = (self.window + self.segment).min(LARGEST_WINDOW);
            return false;
        }
        if self.duplicates != DUPLICATES_OF_LOSS || !end.is_after(self.recover) {
            return false;
        }
        self.reduce_threshold(highest.distance_from(end));
        self.window = self.threshold + DUPLICATES_OF_LOSS * self.segment;
        self.recover = highest;
        self.is_recovering = true;
        true
    }

    /// `is_first`: the same segment hasn't timed out before.
    pub fn time_out(&mut self, in_flight: u32, highest: Sequence, is_first: bool) {
        if is_first {
            self.reduce_threshold(in_flight);
        }
        self.window = self.segment;
        self.recover = highest;
        self.is_recovering = false;
        self.duplicates = 0;
    }

    /// Nothing was sent for so long that the window says nothing about the network any more.
    pub fn restart(&mut self) {
        self.window = self.window.min(first_window(self.segment));
    }

    fn reduce_threshold(&mut self, in_flight: u32) {
        self.threshold = (in_flight / 2).max(2 * self.segment);
    }
}

fn first_window(segment: u32) -> u32 {
    const LONG: u32 = 1095;
    segment * if segment > LONG { 3 } else { 4 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_grow_and_shrink_as_the_standards_say() {
        let at = Sequence;
        let mut congestion = Congestion::new(1000, at(0), false);
        assert_eq!(congestion.window, 4000);
        assert!(!congestion.acknowledge(2000, at(2000), 0));
        assert_eq!(congestion.window, 5000);
        congestion.time_out(8000, at(10_000), true);
        congestion.time_out(1000, at(10_000), false);
        assert_eq!((congestion.window, congestion.threshold), (1000, 4000));
        for step in 0..3 {
            congestion.acknowledge(1000, at(11_000 + 1000 * step), 5000);
        }
        assert_eq!(congestion.window, 4000);
        congestion.acknowledge(1000, at(14_000), 5000);
        assert_eq!(congestion.window, 4250);

        let highest = at(24_000);
        assert_eq!([(); 3].map(|()| congestion.repeat(at(14_000), highest)), [false, false, true]);
        assert_eq!((congestion.window, congestion.threshold), (8000, 5000));
        assert!(!congestion.repeat(at(14_000), highest));
        assert_eq!(congestion.window, 9000);
        assert!(congestion.acknowledge(3000, at(17_000), 7000));
        assert_eq!(congestion.window, 7000);
        assert!(!congestion.acknowledge(7000, highest, 0));
        assert_eq!(congestion.window, 2000);
        assert_eq!([(); 3].map(|()| congestion.repeat(highest, at(30_000))), [false; 3]);
    }

    #[test]
    fn a_loss_is_seen_at_once_after_any_number_of_bytes() {
        let mut congestion = Congestion::new(1000, Sequence(0), false);
        let mut end = Sequence(0);
        for _ in 0..5 {
            end = end.after(1 << 29);
            congestion.acknowledge(1 << 29, end, 0);
        }
        let highest = end.after(9000);
        assert_eq!([(); 3].map(|()| congestion.repeat(end, highest)), [false, false, true]);
    }
}
