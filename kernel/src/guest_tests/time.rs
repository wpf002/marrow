//! Tests of the clock and the periodic timer.

use crate::time::pm_timer;
use crate::{error, info, time};

/// Compares the tick count and the clock with the reference clock, read directly.
pub fn timer_rate() -> bool {
    measure_rate().inspect_err(|failure| error!("timer-rate: {failure}")).is_ok() && is_monotonic()
}

/// The host may stop the CPU of a virtual machine at any time. Then ticks merge, and the two clocks
/// are read some milliseconds apart. On a host with several times as much work as processors that
/// spoils most windows, but not every one, so one good window is enough.
///
/// The best of many short windows has a tick more than the average, so a timer passes unless it is
/// about 15% too slow. Merged ticks can hide one that is too fast, but only on such a host.
fn measure_rate() -> Result<(), &'static str> {
    const SECOND: u64 = pm_timer::FREQUENCY;
    const LONG_WINDOWS: u32 = 5;
    const CLOCK_TOLERANCE_PER_MILLE: u64 = 3;
    /// Ticks from before a window may be made up for within it.
    const MOST_TICK_PERCENT: u64 = 110;
    /// Short enough to fit between two pauses of the CPU.
    const SHORT_WINDOW: u64 = SECOND / 5;
    const SHORT_WINDOWS: u32 = 100;
    /// Of the 20 ticks in a short window, 2 may be missing.
    const LEAST_TICK_PERCENT: u64 = 90;

    let is_not_too_fast = |window: &Window| {
        let Window { ticks, expected_ticks, clock, expected_clock } = window;
        info!("{ticks} ticks, not {expected_ticks}, and {clock} us, not {expected_clock} us");
        let tolerance = expected_clock * CLOCK_TOLERANCE_PER_MILLE / 1000;
        clock.abs_diff(*expected_clock) <= tolerance
            && ticks * 100 <= expected_ticks * MOST_TICK_PERCENT
    };
    find_window(LONG_WINDOWS, SECOND, is_not_too_fast)?
        .ok_or("the clock runs at a wrong speed, or there are too many ticks")?;
    let has_most_ticks =
        |window: &Window| window.ticks * 100 >= window.expected_ticks * LEAST_TICK_PERCENT;
    find_window(SHORT_WINDOWS, SHORT_WINDOW, has_most_ticks)?.ok_or("too few ticks")?;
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
