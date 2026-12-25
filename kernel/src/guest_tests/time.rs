//! Tests of the clock and the periodic timer.

use crate::time::pm_timer;
use crate::{arch, error, info, time};

/// Compares the tick count and the clock with the reference clock, read directly.
pub fn timer_rate() -> bool {
    enable_interrupts();
    measure_rate().inspect_err(|failure| error!("timer-rate: {failure}")).is_ok() && is_monotonic()
}

fn measure_rate() -> Result<(), &'static str> {
    const MEASURED_SECONDS: u64 = 1;
    /// In a virtual machine, ticks merge while the host doesn't run the CPU, so some may be missing.
    const LEAST_TICK_PERCENT: u64 = 70;
    /// One more tick than expected can fall into the window, and one may have been pending.
    const MOST_EXTRA_TICKS: u64 = 2;
    /// The host can also stop the CPU between the readings of the two clocks.
    const CLOCK_TOLERANCE_PER_MILLE: u64 = 10;

    let reference = time::reference_clock().ok_or("no reference clock")?;
    let start_count = reference.read();
    let (start, start_ticks) = (time::now(), time::ticks());
    let counts = reference
        .wait(start_count, pm_timer::FREQUENCY * MEASURED_SECONDS)
        .map_err(|_| "the reference clock is stuck")?;
    let clock = time::now().duration_since(start).as_micros() as u64;
    let ticks = time::ticks() - start_ticks;

    let expected_clock = counts * 1_000_000 / pm_timer::FREQUENCY;
    let expected_ticks = counts * time::TICKS_PER_SECOND / pm_timer::FREQUENCY;
    info!("{ticks} ticks, not {expected_ticks}, and {clock} us, not {expected_clock} us");
    if clock.abs_diff(expected_clock) > expected_clock * CLOCK_TOLERANCE_PER_MILLE / 1000 {
        return Err("the clock runs at a wrong speed");
    }
    if ticks < expected_ticks * LEAST_TICK_PERCENT / 100 {
        return Err("too few ticks");
    }
    if ticks > expected_ticks + MOST_EXTRA_TICKS {
        return Err("too many ticks");
    }
    Ok(())
}

/// Two reads can give the same time, because the host's counter behind the emulated one may advance
/// only every 42 ns. But the clock must never go back and never stop.
fn is_monotonic() -> bool {
    const READS: u32 = 1_000_000;
    const MOST_EQUAL_READS: u32 = 1000;
    let mut previous = time::now();
    let mut equal_reads = 0;
    for _ in 0..READS {
        let next = time::now();
        equal_reads = if next == previous { equal_reads + 1 } else { 0 };
        if next < previous || equal_reads > MOST_EQUAL_READS {
            error!("timer-rate: {next:?} follows {previous:?}, {equal_reads} equal reads");
            return false;
        }
        previous = next;
    }
    true
}

fn enable_interrupts() {
    if !arch::are_interrupts_enabled() {
        arch::enable_interrupts();
    }
}
