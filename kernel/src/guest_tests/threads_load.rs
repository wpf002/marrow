//! Tests that start very many threads, or use everything at the same time.

use super::threads::run_all;
use crate::memory::random::Random;
use crate::memory::stack::{self, KernelStack};
use crate::memory::{self, global_heap};
use crate::task::{self, JoinHandle, WaitQueue};
use crate::{error, info, time};
use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use bootinfo::layout::PAGE_SIZE;
use core::ptr::with_exposed_provenance_mut;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use core::time::Duration;

#[derive(Debug, PartialEq, Eq)]
struct Resources {
    free_frames: u64,
    free_stack_slots: usize,
    used_heap_bytes: usize,
}

impl Resources {
    fn now() -> Self {
        Self {
            free_frames: memory::free_frame_count(),
            free_stack_slots: stack::free_slot_count(),
            used_heap_bytes: global_heap::used_size(),
        }
    }

    fn is_same_as(&self, before: &Self, step: &str) -> bool {
        if self != before {
            error!("thread-churn: {step} turned {before:?} into {self:?}");
        }
        self == before
    }
}

pub fn thread_churn() -> bool {
    // The first run creates page tables for all stack slots, which stay.
    if !use_up_stack_slots() {
        return false;
    }
    let before = Resources::now();
    use_up_stack_slots()
        && Resources::now().is_same_as(&before, "using up the stack slots")
        && fail_without_frames(&before)
        && Resources::now().is_same_as(&before, "using up the frames")
        && start_and_join()
        && Resources::now().is_same_as(&before, "joining threads")
        && start_and_detach(&before)
}

/// Starts threads until there is no stack slot left. All of them wait at the same time.
fn use_up_stack_slots() -> bool {
    static IS_OPEN: AtomicBool = AtomicBool::new(false);
    static GATE: WaitQueue = WaitQueue::new();
    static PASSED: AtomicUsize = AtomicUsize::new(0);

    IS_OPEN.store(false, Ordering::Relaxed);
    PASSED.store(0, Ordering::Relaxed);
    let slots = stack::free_slot_count();
    let mut handles = Vec::with_capacity(slots);
    while let Ok(handle) = task::spawn("waiter", || {
        GATE.wait_until(|| IS_OPEN.load(Ordering::Relaxed));
        PASSED.fetch_add(1, Ordering::Relaxed);
    }) {
        handles.push(handle);
    }
    let started = handles.len();
    let frames = memory::free_frame_count();
    let fails_again = task::spawn("one too many", || ()).is_err();
    let leaks_nothing = memory::free_frame_count() == frames;
    IS_OPEN.store(true, Ordering::Relaxed);
    GATE.wake_all();
    handles.into_iter().for_each(JoinHandle::join);
    let passed = PASSED.load(Ordering::Relaxed);
    let holds = started == slots && passed == slots && fails_again && leaks_nothing;
    if !holds {
        error!("thread-churn: {started} threads started and {passed} ended with {slots} slots");
    }
    holds
}

/// Takes all memory but a few frames, too few for a stack.
fn fail_without_frames(before: &Resources) -> bool {
    const LARGEST_BLOCK: u64 = 1 << 15;
    const FRAMES_LEFT: u64 = 4;
    let mut blocks: Vec<(u64, u64)> = Vec::with_capacity(4096);
    let mut size = LARGEST_BLOCK;
    while memory::free_frame_count() > FRAMES_LEFT && blocks.len() < blocks.capacity() {
        size = size.min(1 << (memory::free_frame_count() - FRAMES_LEFT).ilog2());
        match memory::allocate_contiguous(size, PAGE_SIZE) {
            Some(start) => blocks.push((start, size)),
            None => size /= 2,
        }
    }
    let frames = memory::free_frame_count();
    let has_failed = task::spawn("one too many", || ()).is_err();
    let leaks_nothing =
        memory::free_frame_count() == frames && stack::free_slot_count() == before.free_stack_slots;
    for (start, size) in blocks {
        for index in 0..size {
            // SAFETY: the frames were allocated above and never used.
            unsafe { memory::free_frame(start + index * PAGE_SIZE) };
        }
    }
    let holds = frames <= FRAMES_LEFT && has_failed && leaks_nothing;
    if !holds {
        error!("thread-churn: failed {has_failed}, leaks nothing {leaks_nothing}, {frames} frames");
    }
    holds
}

const CHURN_COUNT: usize = 3000;
/// Heap memory that each thread owns, to show that it is dropped with the entry function.
const OWNED_BYTES: usize = 200;

fn start_and_join() -> bool {
    static SUM: AtomicUsize = AtomicUsize::new(0);
    for index in 0..CHURN_COUNT {
        let owned = Box::new([1_u8; OWNED_BYTES]);
        let started = task::spawn("joined", move || {
            SUM.fetch_add(index + owned.len(), Ordering::Relaxed);
        });
        match started {
            Ok(handle) => handle.join(),
            Err(error) => {
                error!("thread-churn: {error}");
                return false;
            }
        }
        // The thread must have run before `join` returned.
        let expected = index * (index + 1) / 2 + (index + 1) * OWNED_BYTES;
        if SUM.load(Ordering::Relaxed) != expected {
            error!("thread-churn: joined thread {index} before it had finished");
            return false;
        }
    }
    true
}

fn start_and_detach(before: &Resources) -> bool {
    const BATCH: usize = 300;
    const TIME_LIMIT: Duration = Duration::from_secs(20);
    static FINISHED: AtomicUsize = AtomicUsize::new(0);
    for batch in 1..=CHURN_COUNT / BATCH {
        for index in 0..BATCH {
            let owned = Box::new([1_u8; OWNED_BYTES]);
            let started = task::spawn("detached", move || {
                if index % 2 == 0 {
                    task::yield_now();
                }
                let count = owned.iter().filter(|byte| **byte == 1).count() / OWNED_BYTES;
                drop(owned);
                FINISHED.fetch_add(count, Ordering::Relaxed);
                if index % 3 == 0 {
                    task::exit();
                }
            });
            if let Err(error) = started {
                error!("thread-churn: {error}");
                return false;
            }
        }
        let end = time::now() + TIME_LIMIT;
        while stack::free_slot_count() < before.free_stack_slots && time::now() < end {
            task::yield_now();
        }
        let finished = FINISHED.load(Ordering::Relaxed);
        if finished != batch * BATCH {
            error!("thread-churn: {finished} detached threads finished, not {}", batch * BATCH);
            return false;
        }
        if !Resources::now().is_same_as(before, "detaching threads") {
            return false;
        }
    }
    true
}

const LOGGER_NAMES: [&str; 4] = ["ada", "bela", "cleo", "dora"];
/// The number of lines and their text are mirrored in `tools/xtask/src/cases.rs`.
const LINES_PER_LOGGER: usize = 40;

/// Threads log numbered lines, which the host counts, and use every kind of memory meanwhile.
pub fn concurrency() -> bool {
    static FAILURES: AtomicUsize = AtomicUsize::new(0);
    let mut handles = Vec::new();
    for (seed, name) in (1..).zip(LOGGER_NAMES) {
        let started = task::spawn(name, move || {
            let mut random = Random::new(seed);
            for line in 0..LINES_PER_LOGGER {
                info!(
                    "concurrency: {} logs line {line} of {LINES_PER_LOGGER}, and it is whole",
                    task::current_name()
                );
                if let Err(reason) = use_memory(&mut random, seed as u8) {
                    error!("concurrency: {reason}");
                    FAILURES.fetch_add(1, Ordering::Relaxed);
                }
            }
        });
        match started {
            Ok(handle) => handles.push(handle),
            Err(error) => {
                error!("concurrency: {error}");
                return false;
            }
        }
    }
    handles.into_iter().for_each(JoinHandle::join);
    FAILURES.load(Ordering::Relaxed) == 0
}

/// Fills heap blocks, a frame and a stack with `mark` and checks later that no other thread has
/// written to them.
fn use_memory(random: &mut Random, mark: u8) -> Result<(), &'static str> {
    const BLOCK_COUNT: usize = 20;
    const LARGEST_BLOCK: u64 = 6000;
    const STACK_PAGES: u64 = 3;
    let mut blocks: Vec<Box<[u8]>> = Vec::new();
    for _ in 0..BLOCK_COUNT {
        blocks.push(vec![mark; 1 + random.below(LARGEST_BLOCK) as usize].into());
    }
    let frame = memory::allocate_frame().ok_or("no frame is free")?;
    let stack = KernelStack::allocate(STACK_PAGES).map_err(|_| "no stack is free")?;
    let areas = [
        (memory::direct_map_address(frame), PAGE_SIZE),
        (stack.top() - STACK_PAGES * PAGE_SIZE, STACK_PAGES * PAGE_SIZE),
    ]
    .map(|(start, byte_length)| {
        let start = with_exposed_provenance_mut::<u8>(start as usize);
        // SAFETY: the area is mapped writable and was just allocated for this function alone. It
        // is initialised before the slice is made.
        unsafe {
            start.write_bytes(mark, byte_length as usize);
            core::slice::from_raw_parts(start, byte_length as usize)
        }
    });
    task::yield_now();
    let is_intact = blocks.iter().all(|block| is_filled(block, mark))
        && areas.iter().all(|area| is_filled(area, mark));
    drop(stack);
    // SAFETY: the frame was allocated above, and its slice isn't used any more.
    unsafe { memory::free_frame(frame) };
    if is_intact { Ok(()) } else { Err("another thread changed memory") }
}

/// Volatile, so that the compiler can't conclude the answer from the writes.
fn is_filled(area: &[u8], mark: u8) -> bool {
    // SAFETY: a reference is valid for reads.
    area.iter().all(|byte| unsafe { core::ptr::from_ref(byte).read_volatile() } == mark)
}

/// Runs threads of [`run_all`] that log without end.
pub fn log_forever(count: usize) -> bool {
    run_all("logger", 0..count, |logger| {
        for line in 0_u64.. {
            info!("logger {logger} writes line {line}");
        }
    })
}
