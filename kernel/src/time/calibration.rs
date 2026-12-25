//! Measures the time stamp counter and the local APIC timer against the reference clock.
//!
//! In a virtual machine the host may stop the CPU between any two instructions. So a sample shows
//! how long it took, only the quickest of several counts, and a window with none that was quick
//! enough is measured again. The result counts only if the window after it agrees, because the
//! reference may go round unnoticed while the CPU is stopped.

use super::TICKS_PER_SECOND;
use super::pm_timer::{self, PmTimer, Register, Stuck};
use crate::arch::apic::TIMER_DIVISOR;
use core::fmt;
use core::ops::RangeInclusive;

/// The two counters to measure.
pub trait Counters {
    fn time_stamp(&self) -> u64;
    /// Counts down and is reloaded with its highest value by [`Counters::restart_apic_timer`].
    fn apic_timer(&self) -> u32;
    fn restart_apic_timer(&self);
}

const WINDOW_MILLISECONDS: u64 = 50;
const WINDOW_COUNTS: u64 = pm_timer::FREQUENCY * WINDOW_MILLISECONDS / 1000;
/// A longer window means that the CPU was stopped for a while.
const LONGEST_WINDOW_COUNTS: u64 = 4 * WINDOW_COUNTS;
const WINDOW_ATTEMPTS: u32 = 10;
const SAMPLE_ATTEMPTS: u32 = 16;
/// Reading both samples may take this fraction of the window, which bounds the error of the result.
const SAMPLE_FRACTION: u64 = 1000;
/// Two windows agree if they differ by less than this fraction, which leaves room for the sampling
/// error of both.
const AGREEMENT_FRACTION: u64 = 250;

const PLAUSIBLE_TIME_STAMP: RangeInclusive<u64> = 1_000_000..=10_000_000_000;
/// Before the divisor. Gives the periodic timer at least 625 counts per tick.
const PLAUSIBLE_APIC_TIMER: RangeInclusive<u64> = 1_000_000..=10_000_000_000;

const _: () = {
    let slowest = *PLAUSIBLE_APIC_TIMER.start() / TIMER_DIVISOR / TICKS_PER_SECOND;
    let fastest = *PLAUSIBLE_APIC_TIMER.end() / TIMER_DIVISOR / TICKS_PER_SECOND;
    assert!(slowest == 625 && fastest <= u32::MAX as u64);
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalibrationError {
    ReferenceStuck,
    /// No two windows in a row were good and agreed.
    Disturbed,
    /// Counts per second that no real counter has.
    TimeStampOutOfRange(u64),
    ApicTimerOutOfRange(u64),
}

impl fmt::Display for CalibrationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReferenceStuck => write!(formatter, "the reference clock doesn't count"),
            Self::Disturbed => write!(formatter, "the clocks don't agree on their speeds"),
            Self::TimeStampOutOfRange(frequency) => {
                write!(formatter, "the time stamp counter can't run at {frequency} Hz")
            }
            Self::ApicTimerOutOfRange(frequency) => {
                write!(formatter, "the local APIC timer can't run at {frequency} Hz")
            }
        }
    }
}

impl From<Stuck> for CalibrationError {
    fn from(Stuck: Stuck) -> Self {
        Self::ReferenceStuck
    }
}

/// In counts per second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frequencies {
    pub time_stamp: u64,
    /// The timer's input clock, before the divisor.
    pub apic_timer: u64,
}

impl Frequencies {
    /// What the divided timer counts from one tick to the next.
    pub const fn apic_counts_per_tick(&self) -> u32 {
        (self.apic_timer / TIMER_DIVISOR / TICKS_PER_SECOND) as u32
    }

    fn agrees_with(&self, other: &Self) -> bool {
        let is_close = |a: u64, b: u64| a.abs_diff(b) <= a / AGREEMENT_FRACTION;
        is_close(self.time_stamp, other.time_stamp) && is_close(self.apic_timer, other.apic_timer)
    }
}

/// All three clocks at nearly the same time.
#[derive(Clone, Copy)]
struct Sample {
    time_stamp: u64,
    /// How far the time stamp counter got while the others were read.
    duration: u64,
    apic_timer: u32,
    reference: u32,
}

impl Sample {
    fn take(counters: &impl Counters, reference: &PmTimer<impl Register>) -> Self {
        let time_stamp = counters.time_stamp();
        let apic_timer = counters.apic_timer();
        let reference = reference.read();
        let duration = counters.time_stamp().saturating_sub(time_stamp);
        Self { time_stamp, duration, apic_timer, reference }
    }

    fn take_quickest(counters: &impl Counters, reference: &PmTimer<impl Register>) -> Self {
        let first = Self::take(counters, reference);
        (1..SAMPLE_ATTEMPTS).fold(first, |quickest, _| {
            let next = Self::take(counters, reference);
            if next.duration < quickest.duration { next } else { quickest }
        })
    }
}

pub fn calibrate(
    counters: &impl Counters,
    reference: &PmTimer<impl Register>,
) -> Result<Frequencies, CalibrationError> {
    let mut previous: Option<Frequencies> = None;
    for _ in 0..WINDOW_ATTEMPTS {
        let current = measure_window(counters, reference)?;
        if let (Some(previous), Some(current)) = (previous, current)
            && current.agrees_with(&previous)
        {
            return check(current);
        }
        previous = current;
    }
    Err(CalibrationError::Disturbed)
}

/// `None` if the CPU was stopped at a bad moment.
fn measure_window(
    counters: &impl Counters,
    reference: &PmTimer<impl Register>,
) -> Result<Option<Frequencies>, Stuck> {
    counters.restart_apic_timer();
    let start = Sample::take_quickest(counters, reference);
    let waited = reference.wait(start.reference, WINDOW_COUNTS)?;
    let end = Sample::take_quickest(counters, reference);

    let window = u64::from(reference.elapsed(start.reference, end.reference));
    let time_stamps = end.time_stamp.saturating_sub(start.time_stamp);
    let sampling = start.duration.saturating_add(end.duration);
    let is_too_long = waited.max(window) > LONGEST_WINDOW_COUNTS;
    if is_too_long || window == 0 || sampling > time_stamps / SAMPLE_FRACTION {
        return Ok(None);
    }
    let per_second = |counts: u64| {
        let frequency = u128::from(counts) * u128::from(pm_timer::FREQUENCY) / u128::from(window);
        u64::try_from(frequency).unwrap_or(u64::MAX)
    };
    let apic_counts = u64::from(start.apic_timer.wrapping_sub(end.apic_timer));
    Ok(Some(Frequencies {
        time_stamp: per_second(time_stamps),
        apic_timer: per_second(apic_counts * TIMER_DIVISOR),
    }))
}

fn check(frequencies: Frequencies) -> Result<Frequencies, CalibrationError> {
    let Frequencies { time_stamp, apic_timer } = frequencies;
    if !PLAUSIBLE_TIME_STAMP.contains(&time_stamp) {
        Err(CalibrationError::TimeStampOutOfRange(time_stamp))
    } else if !PLAUSIBLE_APIC_TIMER.contains(&apic_timer) {
        Err(CalibrationError::ApicTimerOutOfRange(apic_timer))
    } else {
        Ok(frequencies)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const NANOSECONDS_PER_SECOND: u128 = 1_000_000_000;
    const READ_NANOSECONDS: u64 = 700;

    /// Three clocks that run off one simulated time, which every read advances.
    struct Machine {
        nanoseconds: Cell<u64>,
        apic_start: Cell<u64>,
        reads: Cell<u64>,
        time_stamp_frequency: u64,
        apic_frequency: u64,
        /// The host stops the CPU for the given nanoseconds before each read that this picks.
        stall: fn(read: u64) -> u64,
    }

    impl Machine {
        fn new(time_stamp_frequency: u64, apic_frequency: u64, stall: fn(u64) -> u64) -> Self {
            Self {
                nanoseconds: Cell::new(3_000_000_000),
                apic_start: Cell::new(0),
                reads: Cell::new(0),
                time_stamp_frequency,
                apic_frequency,
                stall,
            }
        }

        fn advance(&self) -> u64 {
            let read = self.reads.get();
            self.reads.set(read + 1);
            let now = self.nanoseconds.get() + READ_NANOSECONDS + (self.stall)(read);
            self.nanoseconds.set(now);
            now
        }

        fn calibrate(&self) -> Result<Frequencies, CalibrationError> {
            calibrate(self, &PmTimer::new(self, false))
        }
    }

    fn counts(nanoseconds: u64, frequency: u64) -> u64 {
        (u128::from(nanoseconds) * u128::from(frequency) / NANOSECONDS_PER_SECOND) as u64
    }

    impl Counters for Machine {
        fn time_stamp(&self) -> u64 {
            counts(self.advance(), self.time_stamp_frequency)
        }

        fn apic_timer(&self) -> u32 {
            let elapsed = self.advance() - self.apic_start.get();
            u32::MAX - counts(elapsed, self.apic_frequency / TIMER_DIVISOR) as u32
        }

        fn restart_apic_timer(&self) {
            self.apic_start.set(self.advance());
        }
    }

    impl Register for &Machine {
        fn read(&self) -> u32 {
            counts(self.advance(), pm_timer::FREQUENCY) as u32
        }
    }

    fn assert_close(measured: u64, actual: u64) {
        let error = measured.abs_diff(actual);
        assert!(error <= actual / 1000, "{measured} Hz instead of {actual} Hz");
    }

    #[test]
    fn both_frequencies_are_found() {
        for (time_stamp, apic) in [(2_899_999_317, 1_000_000_000), (24_000_000, 25_000_000)] {
            let frequencies = Machine::new(time_stamp, apic, |_| 0).calibrate().unwrap();
            assert_close(frequencies.time_stamp, time_stamp);
            assert_close(frequencies.apic_timer, apic);
        }
        let frequencies = Frequencies { time_stamp: 1, apic_timer: 1_000_000_000 };
        assert_eq!(frequencies.apic_counts_per_tick(), 625_000);
    }

    #[test]
    fn stalls_do_not_change_the_result() {
        const MILLISECOND: u64 = 1_000_000;
        let stalls: [fn(u64) -> u64; 3] = [
            // Most samples are disturbed.
            |read| if read % 5 != 0 || read % 3 == 0 { 0 } else { 2 * MILLISECOND },
            // Long enough for the reference to go round once and seem to have a normal window.
            |read| if read == 1000 { 4_700 * MILLISECOND } else { 0 },
            // The whole first window is useless.
            |read| if read < 100 { MILLISECOND } else { 0 },
        ];
        for stall in stalls {
            let frequencies = Machine::new(3_000_000_000, 100_000_000, stall).calibrate().unwrap();
            assert_close(frequencies.time_stamp, 3_000_000_000);
            assert_close(frequencies.apic_timer, 100_000_000);
        }
    }

    #[test]
    fn a_cpu_that_never_runs_undisturbed_is_an_error() {
        let machine = Machine::new(1_000_000_000, 1_000_000_000, |_| 1_000_000);
        assert_eq!(machine.calibrate(), Err(CalibrationError::Disturbed));
    }

    #[test]
    fn a_stopped_reference_is_an_error() {
        struct Stopped;
        impl Register for Stopped {
            fn read(&self) -> u32 {
                u32::MAX
            }
        }
        let machine = Machine::new(1_000_000_000, 1_000_000_000, |_| 0);
        let result = calibrate(&machine, &PmTimer::new(Stopped, true));
        assert_eq!(result, Err(CalibrationError::ReferenceStuck));
    }

    #[test]
    fn implausible_frequencies_are_refused() {
        let calibrate = |time_stamp, apic| Machine::new(time_stamp, apic, |_| 0).calibrate();
        assert!(matches!(
            calibrate(20_000_000_000, 1_000_000_000),
            Err(CalibrationError::TimeStampOutOfRange(19_900_000_000..20_100_000_000))
        ));
        assert_eq!(
            calibrate(1_000_000_000, 16),
            Err(CalibrationError::ApicTimerOutOfRange(0)),
            "a timer that doesn't count"
        );
        assert_eq!(calibrate(0, 1_000_000), Err(CalibrationError::TimeStampOutOfRange(0)));
    }
}
