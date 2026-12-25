//! Measures the time stamp counter and the local APIC timer against the reference clock.
//!
//! In a virtual machine the host may stop the CPU between any two instructions. So a sample shows
//! how long it took, only the quickest of several counts, and a window with none that was quick
//! enough is measured again.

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
/// A longer window means that the CPU was stopped, maybe so long that a timer went round.
const LONGEST_WINDOW_COUNTS: u64 = 4 * WINDOW_COUNTS;
const WINDOW_ATTEMPTS: u32 = 10;
const SAMPLE_ATTEMPTS: u32 = 16;
/// Reading both samples may take this fraction of the window, which bounds the error of the result.
const SAMPLE_FRACTION: u64 = 1000;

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
    /// The CPU was interrupted in every attempt.
    Disturbed,
    /// Counts per second that no real counter has.
    TimeStampOutOfRange(u64),
    ApicTimerOutOfRange(u64),
}

impl fmt::Display for CalibrationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReferenceStuck => write!(formatter, "the reference clock doesn't count"),
            Self::Disturbed => write!(formatter, "the CPU stopped during every calibration"),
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
    for _ in 0..WINDOW_ATTEMPTS {
        if let Some(frequencies) = measure_window(counters, reference)? {
            return check(frequencies);
        }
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
