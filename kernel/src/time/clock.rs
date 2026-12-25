//! Turns readings of the time stamp counter into nanoseconds.

use super::instant::Instant;
use core::sync::atomic::{AtomicU64, Ordering};

pub const NANOSECONDS_PER_SECOND: u64 = 1_000_000_000;
/// Fraction bits of the factor. With the slowest counter that calibration accepts, the factor is
/// 1000 ns, so it still fits 64 bits. The rounding error stays below 1 ns per hour from there up
/// to 10 GHz.
const FRACTION_BITS: u32 = 52;

/// Runs from [`Clock::start`] on. Reading it takes no lock, so interrupt handlers may do so.
pub struct Clock {
    /// Counter value at the start.
    origin: AtomicU64,
    /// Nanoseconds per count as a fixed-point number. Zero until the start.
    factor: AtomicU64,
}

impl Clock {
    pub const fn new() -> Self {
        Self { origin: AtomicU64::new(0), factor: AtomicU64::new(0) }
    }

    /// `frequency` is in counts per second and at least 1 MHz.
    pub fn start(&self, origin: u64, frequency: u64) {
        let factor = (u128::from(NANOSECONDS_PER_SECOND) << FRACTION_BITS) / u128::from(frequency);
        let factor = u64::try_from(factor).expect("calibration refuses slower counters");
        self.origin.store(origin, Ordering::Relaxed);
        // Makes the origin visible to every reader that sees the factor.
        self.factor.store(factor, Ordering::Release);
    }

    /// Time zero before the start.
    pub fn at(&self, counter: u64) -> Instant {
        let factor = self.factor.load(Ordering::Acquire);
        let elapsed = counter.saturating_sub(self.origin.load(Ordering::Relaxed));
        let nanoseconds = (u128::from(elapsed) * u128::from(factor)) >> FRACTION_BITS;
        Instant::from_nanoseconds(u64::try_from(nanoseconds).unwrap_or(u64::MAX))
    }
}

impl Default for Clock {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::time::Duration;

    const YEAR_SECONDS: u64 = 365 * 24 * 3600;

    fn clock(origin: u64, frequency: u64) -> Clock {
        let clock = Clock::new();
        clock.start(origin, frequency);
        clock
    }

    #[test]
    fn it_starts_at_zero_and_rounds_down() {
        let clock = clock(1000, 3_000_000_000);
        // Readings before the origin can't happen on one CPU, but must not wrap.
        for counter in [0, 1000, 1002] {
            assert_eq!(clock.at(counter), Instant::from_nanoseconds(0));
        }
        assert_eq!(clock.at(1004), Instant::from_nanoseconds(1));
        assert_eq!(Clock::new().at(u64::MAX), Instant::from_nanoseconds(0));
    }

    #[test]
    fn it_stays_exact_for_a_hundred_years() {
        for frequency in [1_000_000, 24_000_000, 1_000_000_000, 2_899_999_317, 5_700_000_000] {
            let clock = clock(77, frequency);
            for seconds in [1, 3600, YEAR_SECONDS, 100 * YEAR_SECONDS] {
                let shown = clock.at(77 + seconds * frequency);
                let exact = Instant::from_nanoseconds(seconds * NANOSECONDS_PER_SECOND);
                let error = exact.duration_since(shown);
                assert!(shown <= exact);
                assert!(error <= Duration::from_nanos(seconds / 3600 + 1), "{error:?}");
            }
        }
    }

    #[test]
    fn it_never_runs_backwards() {
        let clock = clock(0, 2_899_999_317);
        for start in [0, 1 << 32, 100 * YEAR_SECONDS * 2_899_999_317, u64::MAX - 100_000] {
            let mut previous = clock.at(start);
            for counter in start..start + 100_000 {
                let next = clock.at(counter);
                assert!(next >= previous, "at {counter}");
                previous = next;
            }
        }
    }
}
