//! Tests of wait queues.

use super::threads::run_all;
use crate::sync::SpinLock;
use crate::task::{self, JoinHandle, WaitQueue};
use crate::{error, time};
use alloc::vec::Vec;
use core::hint::spin_loop;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use core::time::Duration;

pub fn wait_queue() -> bool {
    alternate() && produce_and_consume() && wake_in_order() && wake_from_sleeper()
}

/// Two threads take turns. A lost wakeup would stop both for good.
fn alternate() -> bool {
    const TURNS: usize = 20_000;
    static TURN: AtomicUsize = AtomicUsize::new(0);
    static CHANGED: WaitQueue = WaitQueue::new();

    let have_run = run_all("player", 0..2, |player| {
        for _ in 0..TURNS / 2 {
            CHANGED.wait_until(|| TURN.load(Ordering::Relaxed) % 2 == player);
            TURN.fetch_add(1, Ordering::Relaxed);
            CHANGED.wake_one();
        }
    });
    let turns = TURN.load(Ordering::Relaxed);
    if turns != TURNS {
        error!("wait-queue: {turns} turns, not {TURNS}");
    }
    have_run && turns == TURNS
}

/// A bounded buffer with several threads on either side.
fn produce_and_consume() -> bool {
    const SIDE: usize = 4;
    const ITEMS_PER_THREAD: usize = 4000;
    const ITEM_COUNT: usize = SIDE * ITEMS_PER_THREAD;
    /// Small, so that both sides wait often.
    const BUFFER_SIZE: usize = 5;
    static BUFFER: SpinLock<Vec<usize>> = SpinLock::new(Vec::new());
    static NOT_EMPTY: WaitQueue = WaitQueue::new();
    static NOT_FULL: WaitQueue = WaitQueue::new();
    static RECEIVED: [AtomicU32; ITEM_COUNT] = [const { AtomicU32::new(0) }; ITEM_COUNT];

    fn produce(producer: usize) {
        for item in producer * ITEMS_PER_THREAD..(producer + 1) * ITEMS_PER_THREAD {
            NOT_FULL.wait_until(|| {
                let mut buffer = BUFFER.lock();
                let has_room = buffer.len() < BUFFER_SIZE;
                if has_room {
                    buffer.push(item);
                }
                has_room
            });
            NOT_EMPTY.wake_one();
        }
    }

    fn consume() {
        for _ in 0..ITEMS_PER_THREAD {
            let mut item = None;
            NOT_EMPTY.wait_until(|| {
                item = BUFFER.lock().pop();
                item.is_some()
            });
            NOT_FULL.wake_one();
            if let Some(item) = item {
                RECEIVED[item].fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    let have_run =
        run_all(
            "trader",
            0..2 * SIDE,
            |index| {
                if index < SIDE { produce(index) } else { consume() }
            },
        );
    let wrong = RECEIVED.iter().filter(|count| count.load(Ordering::Relaxed) != 1).count();
    if wrong > 0 {
        error!("wait-queue: {wrong} items were not received exactly once");
    }
    *BUFFER.lock() = Vec::new();
    have_run && wrong == 0
}

/// The condition is true for every waiter from the start of the wakeups, so only the queue decides
/// how many threads go on, and which.
fn wake_in_order() -> bool {
    const WAITERS: usize = 6;
    static ARRIVED: AtomicUsize = AtomicUsize::new(0);
    static IS_OPEN: AtomicBool = AtomicBool::new(false);
    static GATE: WaitQueue = WaitQueue::new();
    static WOKEN: SpinLock<[usize; WAITERS]> = SpinLock::new([usize::MAX; WAITERS]);
    static WOKEN_COUNT: AtomicUsize = AtomicUsize::new(0);

    let mut handles = Vec::new();
    for _ in 0..WAITERS {
        let waiter = task::spawn("waiter", || {
            let mut place = None;
            GATE.wait_until(|| {
                place.get_or_insert_with(|| ARRIVED.fetch_add(1, Ordering::Relaxed));
                IS_OPEN.load(Ordering::Relaxed)
            });
            let count = WOKEN_COUNT.fetch_add(1, Ordering::Relaxed);
            WOKEN.lock()[count] = place.unwrap_or(usize::MAX);
        });
        match waiter {
            Ok(handle) => handles.push(handle),
            Err(error) => {
                error!("wait-queue: {error}");
                return false;
            }
        }
    }
    while ARRIVED.load(Ordering::Relaxed) < WAITERS {
        task::yield_now();
    }
    IS_OPEN.store(true, Ordering::Relaxed);
    for expected in 0..WAITERS / 2 {
        let before = WOKEN_COUNT.load(Ordering::Relaxed);
        GATE.wake_one();
        // Long enough for every thread that is ready to run to its end.
        task::sleep(Duration::from_millis(30));
        let after = WOKEN_COUNT.load(Ordering::Relaxed);
        if (before, after) != (expected, expected + 1) {
            error!("wait-queue: wake_one took the count from {before} to {after}");
            return false;
        }
    }
    GATE.wake_all();
    handles.into_iter().for_each(JoinHandle::join);
    let order = *WOKEN.lock();
    let is_in_order = order.iter().enumerate().all(|(position, place)| position == *place);
    if !is_in_order {
        error!("wait-queue: the threads woke in the order {order:?}");
    }
    is_in_order
}

/// The timer interrupt makes a sleeper ready, which then wakes a waiter. The waiter spends so long
/// between reading the flag and going to sleep that a tick arrives in between. If the waker ran
/// there, its wakeup would find nobody, and both threads would wait for good.
fn wake_from_sleeper() -> bool {
    const ROUNDS: usize = 60;
    const SLEEP: Duration = Duration::from_millis(1);
    /// More than a tick, because the check starts right after one.
    const CHECK_TIME: Duration = Duration::from_millis(12);
    static IS_SET: AtomicBool = AtomicBool::new(false);
    static SET: WaitQueue = WaitQueue::new();
    static CLEARED: WaitQueue = WaitQueue::new();

    fn take_slowly() -> bool {
        let was_set = IS_SET.swap(false, Ordering::Relaxed);
        let end = time::now() + CHECK_TIME;
        while !was_set && time::now() < end {
            spin_loop();
        }
        was_set
    }

    let start = time::now();
    let have_run = run_all("partner", [true, false], |is_waker| {
        for _ in 0..ROUNDS {
            if is_waker {
                task::sleep(SLEEP);
                IS_SET.store(true, Ordering::Relaxed);
                SET.wake_one();
                CLEARED.wait_until(|| !IS_SET.load(Ordering::Relaxed));
            } else {
                SET.wait_until(take_slowly);
                CLEARED.wake_one();
            }
        }
    });
    let elapsed = time::now().duration_since(start);
    let has_slept = elapsed >= SLEEP * ROUNDS as u32;
    if !has_slept {
        error!("wait-queue: {ROUNDS} sleeps took only {elapsed:?}");
    }
    have_run && has_slept
}

pub fn timed_wait() -> bool {
    time_runs_out() && wakeup_beats_the_timeout() && alternate_with_timeouts()
}

fn time_runs_out() -> bool {
    const TIMEOUT: Duration = Duration::from_millis(50);
    static SILENT: WaitQueue = WaitQueue::new();

    let start = time::now();
    let mut checks = 0;
    let holds = SILENT.wait_until_timeout(TIMEOUT, || {
        checks += 1;
        false
    });
    let elapsed = time::now().duration_since(start);
    if holds || elapsed < TIMEOUT || checks < 2 {
        error!("timed-wait: {holds} after {elapsed:?} and {checks} checks");
        return false;
    }
    true
}

/// The timeout is so long that the test fails by its time limit if the wakeup has no effect.
fn wakeup_beats_the_timeout() -> bool {
    const TIMEOUT: Duration = Duration::from_secs(3600);
    static IS_SET: AtomicBool = AtomicBool::new(false);
    static HAS_SEEN_IT: AtomicBool = AtomicBool::new(false);
    static CHANGED: WaitQueue = WaitQueue::new();

    let waiter = match task::spawn("waiter", || {
        let holds = CHANGED.wait_until_timeout(TIMEOUT, || IS_SET.load(Ordering::Relaxed));
        HAS_SEEN_IT.store(holds, Ordering::Relaxed);
    }) {
        Ok(waiter) => waiter,
        Err(error) => {
            error!("timed-wait: {error}");
            return false;
        }
    };
    task::sleep(Duration::from_millis(30));
    IS_SET.store(true, Ordering::Relaxed);
    CHANGED.wake_all();
    waiter.join();
    let holds = HAS_SEEN_IT.load(Ordering::Relaxed);
    if !holds {
        error!("timed-wait: the waiter gave up");
    }
    holds
}

/// Two threads take turns while their waits also time out again and again, so that wakeups and
/// timeouts meet at every point.
fn alternate_with_timeouts() -> bool {
    const TURNS: usize = 4000;
    static TURN: AtomicUsize = AtomicUsize::new(0);
    static CHANGED: WaitQueue = WaitQueue::new();

    let have_run = run_all("player", 0..2, |player| {
        for turn in 0..TURNS / 2 {
            let timeout = Duration::from_millis((turn % 3) as u64 * 5);
            while !CHANGED
                .wait_until_timeout(timeout, || TURN.load(Ordering::Relaxed) % 2 == player)
            {
            }
            TURN.fetch_add(1, Ordering::Relaxed);
            CHANGED.wake_one();
        }
    });
    let turns = TURN.load(Ordering::Relaxed);
    if turns != TURNS {
        error!("timed-wait: {turns} turns, not {TURNS}");
    }
    have_run && turns == TURNS
}
