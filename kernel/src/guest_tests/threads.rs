//! Tests of preemption, register preservation and sleeping.

use super::registers;
use crate::error;
use crate::sync::ThreadLock;
use crate::task::{self, JoinHandle};
use crate::time::{self, Instant};
use alloc::vec::Vec;
use core::hint::spin_loop;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use core::time::Duration;

/// Starts one thread per item and returns once all have finished. False if one couldn't start.
pub fn run_all<Item: Send + 'static>(
    name: &'static str,
    items: impl IntoIterator<Item = Item>,
    body: fn(Item),
) -> bool {
    let handles: Result<Vec<JoinHandle>, _> =
        items.into_iter().map(|item| task::spawn(name, move || body(item))).collect();
    match handles {
        Ok(handles) => {
            handles.into_iter().for_each(JoinHandle::join);
            true
        }
        Err(error) => {
            error!("{name}: {error}");
            false
        }
    }
}

const SPINNER_COUNT: usize = 4;
/// About 50 time slices for each spinner.
const SPIN_TIME: Duration = Duration::from_secs(2);

/// Threads that never give up the CPU must all get a similar share of it. Without preemption the
/// first one would keep it until the time is up.
pub fn preemption() -> bool {
    static PROGRESS: [AtomicU64; SPINNER_COUNT] = [const { AtomicU64::new(0) }; SPINNER_COUNT];

    let end = time::now() + SPIN_TIME;
    let have_run =
        run_all("spinner", (0..SPINNER_COUNT).map(|index| (index, end)), |(index, end)| {
            while time::now() < end {
                PROGRESS[index].fetch_add(1, Ordering::Relaxed);
            }
        });
    let progress = PROGRESS.each_ref().map(|count| count.load(Ordering::Relaxed));
    let least = progress.into_iter().min().unwrap_or(0);
    let most = progress.into_iter().max().unwrap_or(0);
    // A pause of the emulated CPU costs one spinner a single slice, because the overdue tick
    // arrives right after it.
    let is_fair = least > 0 && most < 2 * least;
    if !is_fair {
        error!("preemption: the threads' progress is {progress:?}");
    }
    have_run && is_fair
}

/// A tick while a [`ThreadLock`] is held must not switch threads, but releasing the lock must.
pub fn deferred_switch() -> bool {
    const ROUNDS: usize = 20;
    /// If the host pauses the CPU during a switch, the next tick may take the CPU from the opponent
    /// before it makes progress. Without the switch at the release, every round misses.
    const MOST_MISSED_SWITCHES: usize = ROUNDS / 4;
    static LOCK: ThreadLock<()> = ThreadLock::new(());
    static PROGRESS: AtomicU64 = AtomicU64::new(0);
    static IS_DONE: AtomicBool = AtomicBool::new(false);

    let other = match task::spawn("opponent", || {
        while !IS_DONE.load(Ordering::Relaxed) {
            PROGRESS.fetch_add(1, Ordering::Relaxed);
        }
    }) {
        Ok(handle) => handle,
        Err(error) => {
            error!("deferred-switch: {error}");
            return false;
        }
    };
    let mut early_switches = 0;
    let mut missed_switches = 0;
    for _ in 0..ROUNDS {
        let guard = LOCK.lock();
        let before = PROGRESS.load(Ordering::Relaxed);
        let start = time::ticks();
        while time::ticks() == start {
            spin_loop();
        }
        let at_release = PROGRESS.load(Ordering::Relaxed);
        drop(guard);
        let after = PROGRESS.load(Ordering::Relaxed);
        early_switches += usize::from(at_release != before);
        missed_switches += usize::from(after == at_release);
    }
    IS_DONE.store(true, Ordering::Relaxed);
    other.join();
    let is_correct = early_switches == 0 && missed_switches <= MOST_MISSED_SWITCHES;
    if !is_correct {
        error!("deferred-switch: {early_switches} early and {missed_switches} missed switches");
    }
    is_correct
}

/// Threads fill the registers with values of their own and must find them intact, both across
/// direct switches and across preemptions at arbitrary points.
pub fn register_preservation() -> bool {
    const THREAD_COUNT: usize = 3;
    const PREEMPTIONS: usize = 30;
    /// Several times what the preemptions need.
    const TIME_LIMIT: Duration = Duration::from_secs(8);
    static LAST_RUNNER: AtomicUsize = AtomicUsize::new(usize::MAX);
    /// Threads that have seen enough preemptions. The others need them as opponents until the end.
    static SATISFIED: AtomicUsize = AtomicUsize::new(0);
    static CHANGES: AtomicUsize = AtomicUsize::new(0);

    if !registers::survive_direct_switches() {
        return false;
    }
    let end = time::now() + TIME_LIMIT;
    let have_run =
        run_all("registers", (0..THREAD_COUNT).map(|index| (index, end)), |(index, end)| {
            let mut preemptions = 0;
            let mut round = 0;
            while SATISFIED.load(Ordering::Relaxed) < THREAD_COUNT && time::now() < end {
                LAST_RUNNER.store(index, Ordering::Relaxed);
                if !registers::survive_a_while(index as u64, round) {
                    CHANGES.fetch_add(1, Ordering::Relaxed);
                    return;
                }
                // Another thread has run since the store above, and almost all of that time was spent
                // with the registers filled.
                if LAST_RUNNER.load(Ordering::Relaxed) != index {
                    preemptions += 1;
                    if preemptions == PREEMPTIONS {
                        SATISFIED.fetch_add(1, Ordering::Relaxed);
                    }
                }
                round += 1;
            }
        });
    let satisfied = SATISFIED.load(Ordering::Relaxed);
    if satisfied < THREAD_COUNT {
        error!("register-preservation: only {satisfied} threads were preempted often enough");
    }
    have_run && satisfied == THREAD_COUNT && CHANGES.load(Ordering::Relaxed) == 0
}

/// Sleeps must never end early, and late only by what a tick and the other sleepers explain.
pub fn sleep() -> bool {
    const MILLISECONDS: [u64; 10] = [0, 1, 9, 10, 11, 25, 60, 150, 400, 1000];
    const THREADS_PER_DURATION: usize = 6;
    /// The host may pause the emulated CPU at any point, even though the test runs alone.
    const LONGEST_DELAY: Duration = Duration::from_millis(500);
    static FINISHED: AtomicUsize = AtomicUsize::new(0);
    static WRONG: AtomicUsize = AtomicUsize::new(0);

    let durations = (0..THREADS_PER_DURATION).flat_map(|_| MILLISECONDS).map(Duration::from_millis);
    let have_run = run_all("sleeper", durations, |duration| {
        let start: Instant = time::now();
        task::sleep(duration);
        let elapsed = time::now().duration_since(start);
        if elapsed < duration || elapsed > duration + LONGEST_DELAY {
            error!("sleep: {duration:?} took {elapsed:?}");
            WRONG.fetch_add(1, Ordering::Relaxed);
        }
        FINISHED.fetch_add(1, Ordering::Relaxed);
    });
    have_run
        && WRONG.load(Ordering::Relaxed) == 0
        && FINISHED.load(Ordering::Relaxed) == MILLISECONDS.len() * THREADS_PER_DURATION
}
