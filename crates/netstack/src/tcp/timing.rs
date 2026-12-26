//! How long to wait for an acknowledgement (RFC 6298).

use core::time::Duration;

const FIRST_TIMEOUT: Duration = Duration::from_secs(1);
/// If the first segment was lost, its answer says nothing about the time that others need.
const CAUTIOUS_TIMEOUT: Duration = Duration::from_secs(3);
const SHORTEST_TIMEOUT: Duration = Duration::from_millis(300);
const LONGEST_TIMEOUT: Duration = Duration::from_secs(60);
const GRANULARITY: Duration = Duration::from_millis(1);
/// More doublings than it takes from the shortest to the longest time.
const MOST_DOUBLINGS: u32 = 8;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Timing {
    /// The smoothed time of a round trip and how much it varies.
    measured: Option<(Duration, Duration)>,
    timeout: Duration,
    doublings: u32,
}

impl Timing {
    pub const fn new() -> Self {
        Self { measured: None, timeout: FIRST_TIMEOUT, doublings: 0 }
    }

    pub fn measure(&mut self, time: Duration) {
        let (smoothed, variation) = match self.measured {
            None => (time, time / 2),
            Some((smoothed, variation)) => {
                ((smoothed * 7 + time) / 8, (variation * 3 + smoothed.abs_diff(time)) / 4)
            }
        };
        self.measured = Some((smoothed, variation));
        let timeout = smoothed + (variation * 4).max(GRANULARITY);
        self.timeout = timeout.clamp(SHORTEST_TIMEOUT, LONGEST_TIMEOUT);
    }

    pub fn timeout(&self) -> Duration {
        (self.timeout * (1 << self.doublings)).min(LONGEST_TIMEOUT)
    }

    pub fn back_off(&mut self) {
        self.doublings = (self.doublings + 1).min(MOST_DOUBLINGS);
    }

    pub fn has_backed_off(&self) -> bool {
        self.doublings > 0
    }

    pub fn end_back_off(&mut self) {
        self.doublings = 0;
    }

    /// For a connection that opened only after its first segment was sent again.
    pub fn be_cautious(&mut self) {
        if self.measured.is_none() {
            self.timeout = CAUTIOUS_TIMEOUT;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn milliseconds(count: u64) -> Duration {
        Duration::from_millis(count)
    }

    #[test]
    fn timeouts_follow_the_standard() {
        let mut timing = Timing::new();
        assert_eq!(timing.timeout(), milliseconds(1000));
        timing.measure(milliseconds(400));
        assert_eq!(timing.timeout(), milliseconds(400 + 4 * 200));
        timing.measure(milliseconds(800));
        // 7/8 × 400 + 1/8 × 800 = 450, and 3/4 × 200 + 1/4 × 400 = 250.
        assert_eq!(timing.timeout(), milliseconds(450 + 4 * 250));
        for expected in [2900, 5800, 11600, 23200, 46400, 60000, 60000, 60000, 60000, 60000] {
            timing.back_off();
            assert_eq!(timing.timeout(), milliseconds(expected));
        }
        timing.end_back_off();
        assert_eq!(timing.timeout(), milliseconds(1450));
        for _ in 0..100 {
            timing.measure(milliseconds(1));
        }
        assert_eq!(timing.timeout(), SHORTEST_TIMEOUT);
        timing.measure(Duration::from_secs(1000));
        assert_eq!(timing.timeout(), LONGEST_TIMEOUT);
    }
}
