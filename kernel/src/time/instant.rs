//! Points in time.

use core::ops::Add;
use core::time::Duration;

/// Nanoseconds since the clock started, which was during boot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Instant(u64);

impl Instant {
    pub const fn from_nanoseconds(nanoseconds: u64) -> Self {
        Self(nanoseconds)
    }

    /// Zero if `earlier` is in fact later.
    pub const fn duration_since(self, earlier: Self) -> Duration {
        Duration::from_nanos(self.0.saturating_sub(earlier.0))
    }
}

impl Add<Duration> for Instant {
    type Output = Self;

    /// Stops at the last instant, about 584 years after boot.
    fn add(self, duration: Duration) -> Self {
        let nanoseconds = u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
        Self(self.0.saturating_add(nanoseconds))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adding_and_subtracting_are_exact_in_range() {
        let start = Instant::from_nanoseconds(5);
        let end = start + Duration::new(2, 7);
        assert_eq!(end, Instant::from_nanoseconds(2_000_000_012));
        assert_eq!(end.duration_since(start), Duration::new(2, 7));
        assert!(start < end);
    }

    #[test]
    fn both_saturate() {
        let last = Instant::from_nanoseconds(u64::MAX);
        assert_eq!(Instant::from_nanoseconds(1) + Duration::from_nanos(u64::MAX), last);
        assert_eq!(Instant::from_nanoseconds(1) + Duration::MAX, last);
        assert_eq!(Instant::from_nanoseconds(1).duration_since(last), Duration::ZERO);
    }
}
