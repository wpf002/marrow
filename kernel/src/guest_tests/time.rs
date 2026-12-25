//! Tests of the clock and the periodic timer.

use crate::time::pm_timer;
use crate::{arch, error, info, time};

/// Compares the tick count and the clock with the reference clock, read directly.
pub fn timer_rate() -> bool {
    enable_interrupts();
    measure_rate().inspect_err(|failure| error!("timer-rate: {failure}")).is_ok() && is_monotonic()
}

/// The host may stop the CPU of a virtual machine at any time. Then ticks merge, more than half of
/// them on a host with three times as much work as processors, and the two clocks are read some
/// milliseconds apart. Neither can happen in every window, but a wrong speed shows in all of them.
fn measure_rate() -> Result<(), &'static str> {
    const SECOND: u64 = pm_timer::FREQUENCY;
    const LONG_WINDOWS: u32 = 5;
    const CLOCK_TOLERANCE_PER_MILLE: u64 = 3;
    /// Merged ticks may be made up for, but a timer at twice the speed must fail.
    const MOST_TICK_PERCENT: u64 = 150;
    const SHORT_WINDOWS: u32 = 40;
    /// Of the 25 ticks in a short window, one can fall outside and two may merge.
    const LEAST_TICK_PERCENT: u64 = 85;

    let has_right_speed = |window: &Window| {
        let tolerance = window.expected_clock * CLOCK_TOLERANCE_PER_MILLE / 1000;
        window.clock.abs_diff(window.expected_clock) <= tolerance
    };
    let long = find_window(LONG_WINDOWS, SECOND, has_right_speed)?
        .ok_or("the clock runs at a wrong speed")?;
    let Window { ticks, expected_ticks, clock, expected_clock } = long;
    info!("{ticks} ticks, not {expected_ticks}, and {clock} us, not {expected_clock} us");
    if ticks * 100 > expected_ticks * MOST_TICK_PERCENT {
        return Err("too many ticks");
    }
    let has_most_ticks =
        |window: &Window| window.ticks * 100 >= window.expected_ticks * LEAST_TICK_PERCENT;
    find_window(SHORT_WINDOWS, SECOND / 4, has_most_ticks)?.ok_or("too few ticks")?;
    Ok(())
}

/// Measures windows until one is good. `None` if none is.
fn find_window(
    attempts: u32,
    length: u64,
    is_good: impl Fn(&Window) -> bool,
) -> Result<Option<Window>, &'static str> {
    for _ in 0..attempts {
        let window = measure_window(length)?;
        if is_good(&window) {
            return Ok(Some(window));
        }
    }
    Ok(None)
}

/// Ticks and microseconds that the kernel counted, and what the reference clock says.
struct Window {
    ticks: u64,
    expected_ticks: u64,
    clock: u64,
    expected_clock: u64,
}

fn measure_window(length: u64) -> Result<Window, &'static str> {
    let reference = time::reference_clock().ok_or("no reference clock")?;
    let start_count = reference.read();
    let (start, start_ticks) = (time::now(), time::ticks());
    let counts = reference.wait(start_count, length).map_err(|_| "the reference clock is stuck")?;
    Ok(Window {
        clock: time::now().duration_since(start).as_micros() as u64,
        ticks: time::ticks() - start_ticks,
        expected_ticks: counts * time::TICKS_PER_SECOND / pm_timer::FREQUENCY,
        expected_clock: counts * 1_000_000 / pm_timer::FREQUENCY,
    })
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

pub fn enable_interrupts() {
    if !arch::are_interrupts_enabled() {
        arch::enable_interrupts();
    }
}
