//! Tests of wait queues.

use super::threads::run_all;
use crate::sync::SpinLock;
use crate::task::{self, JoinHandle, WaitQueue};
use crate::{error, time};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use core::time::Duration;

pub fn wait_queue() -> bool {
    alternate() && produce_and_consume() && wake_in_order() && wake_from_sleepers()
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

/// The timer interrupt makes the wakers ready while the machine is idle, or while a thread is
/// anywhere between checking its condition and going to sleep.
fn wake_from_sleepers() -> bool {
    const WAKERS: usize = 8;
    const ROUNDS: usize = 20;
    static PERMITS: AtomicUsize = AtomicUsize::new(0);
    static AVAILABLE: WaitQueue = WaitQueue::new();

    let start = time::now();
    let have_run = run_all("waker", 0..WAKERS + 1, |index| {
        if index < WAKERS {
            for _ in 0..ROUNDS {
                task::sleep(Duration::from_millis(1 + index as u64 * 3));
                PERMITS.fetch_add(1, Ordering::Relaxed);
                AVAILABLE.wake_one();
            }
        } else {
            for _ in 0..WAKERS * ROUNDS {
                AVAILABLE.wait_until(|| {
                    let permits = PERMITS.load(Ordering::Relaxed);
                    let is_available = permits > 0;
                    if is_available {
                        PERMITS.store(permits - 1, Ordering::Relaxed);
                    }
                    is_available
                });
            }
        }
    });
    let left = PERMITS.load(Ordering::Relaxed);
    let elapsed = time::now().duration_since(start);
    // Each round of the shortest sleeper takes at least its sleep.
    let has_slept = elapsed >= Duration::from_millis(ROUNDS as u64);
    if left != 0 || !has_slept {
        error!("wait-queue: {left} permits are left after {elapsed:?}");
    }
    have_run && left == 0 && has_slept
}
