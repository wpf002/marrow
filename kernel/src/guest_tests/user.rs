//! Tests that start user programs. The programs in `user/` check what only they can see, and the
//! host compares what they log about their end with what the kernel logs.

use crate::descriptors;
use crate::memory::stack::{self, KernelStack};
use crate::memory::{self, global_heap};
use crate::process::{self, ProcessId, SpawnError};
use crate::task;
use crate::time::{self, Instant};
use crate::{error, info};
use abi::ExitStatus;
use abi::limits::{PIPE_BYTES, PROCESSES};
use alloc::vec::Vec;
use core::iter;
use core::time::Duration;
use usertests::{entry, exiter, family, fuzz, limits, registers, spinner, storm};

const SUCCESS: ExitStatus = ExitStatus::Exited(0);
pub const INVALID_OPCODE: ExitStatus = ExitStatus::Killed { vector: 6 };
pub const DEBUG: ExitStatus = ExitStatus::Killed { vector: 1 };

/// What programs use up while they run.
#[derive(Debug, PartialEq, Eq)]
pub struct Resources {
    free_frames: u64,
    free_stack_slots: usize,
    used_heap_bytes: usize,
    processes: usize,
    open_files: usize,
    pipes: usize,
    channels: usize,
    shared_objects: usize,
}

impl Resources {
    pub fn now() -> Self {
        Self {
            free_frames: memory::free_frame_count(),
            free_stack_slots: stack::free_slot_count(),
            used_heap_bytes: global_heap::used_size(),
            processes: process::count(),
            open_files: descriptors::open_file_count(),
            pipes: descriptors::pipe_count(),
            channels: descriptors::channel_count(),
            shared_objects: memory::shared_memory::count(),
        }
    }

    /// The kernel keeps page tables for as many stacks as there were at once, and the largest heap.
    /// This makes it use more of both than a test does, so that whatever is missing later is lost.
    /// More stacks than processes can exist, because a process is gone before its last stack is.
    pub fn after_peak() -> Option<Self> {
        const LIFETIME_MILLISECONDS: u32 = 300;
        /// More than all pipes and what the calls of a few programs need at once.
        const LARGEST_USE: usize = 3 * PROCESSES * PIPE_BYTES;
        drop(AllFrames::take());
        drop(memory::allocate_for_program(LARGEST_USE)?);
        let all_stacks: Vec<_> = iter::from_fn(|| KernelStack::allocate(1).ok()).collect();
        drop(all_stacks);
        let sleeper = ("exiter", exiter::argument(LIFETIME_MILLISECONDS, 0), SUCCESS);
        let all_ended = run_together(&[sleeper; PROCESSES]);
        // The next thread to run frees the stack of the one that ended last.
        task::sleep(Duration::from_millis(20));
        all_ended.then(Self::now)
    }

    /// True if they are the same now.
    pub fn are_back(&self, step: &str) -> bool {
        let now = Self::now();
        if now != *self {
            error!("user: {step} turned {self:?} into {now:?}");
        }
        now == *self
    }

    /// Like [`Self::are_back`], for processes that nobody waits for.
    pub fn come_back(&self, step: &str) -> bool {
        const TIME_LIMIT: Duration = Duration::from_secs(20);
        let end = time::now() + TIME_LIMIT;
        while Self::now() != *self && time::now() < end {
            task::sleep(Duration::from_millis(5));
        }
        self.are_back(step)
    }
}

pub fn start(program: &str, argument: u64) -> Option<ProcessId> {
    process::spawn(program, argument)
        .inspect_err(|error| error!("user: {program} {argument:#x} didn't start: {error}"))
        .ok()
}

pub fn ends_with(child: ProcessId, expected: ExitStatus) -> bool {
    let status = process::wait(child);
    if status != Some(expected) {
        error!("user: process {child} ended with {status:?}, not {expected:?}");
    }
    status == Some(expected)
}

pub fn run(program: &str, argument: u64, expected: ExitStatus) -> bool {
    start(program, argument).is_some_and(|child| ends_with(child, expected))
}

/// Starts all programs before it waits for the first.
pub fn run_together(programs: &[(&str, u64, ExitStatus)]) -> bool {
    let children: Vec<Option<ProcessId>> =
        programs.iter().map(|&(program, argument, _)| start(program, argument)).collect();
    let mut all_hold = true;
    for (child, &(.., expected)) in children.into_iter().zip(programs) {
        all_hold &= child.is_some_and(|child| ends_with(child, expected));
    }
    all_hold
}

fn exits_with_own_id(program: &str, argument: u64) -> bool {
    start(program, argument)
        .is_some_and(|child| ends_with(child, ExitStatus::Exited(child.get() as i32)))
}

pub fn exit() -> bool {
    let codes = [0, 1, -1, 101, 256, i32::MAX, i32::MIN];
    let mut ids = Vec::new();
    for code in codes {
        let Some(child) = start("exiter", exiter::argument(0, code)) else { return false };
        if !ends_with(child, ExitStatus::Exited(code)) {
            return false;
        }
        let second = process::wait(child);
        if second.is_some() || child.get() == 0 || ids.contains(&child) {
            error!("user-exit: {child} was {second:?} the second time, after {}", ids.len());
            return false;
        }
        ids.push(child);
    }
    exits_with_own_id("family", family::CHECK_CALLS)
        && exits_with_own_id("family", family::STRANGER | ids[0].get())
        && process::count() == 0
}

pub fn calls() -> bool {
    let arguments = [0, 0x7fff_ffff, 0x8000_0000_0000_0001, u64::MAX - 1];
    arguments
        .into_iter()
        .all(|argument| run("fresh", argument, ExitStatus::Exited(argument as i32)))
        && run("entry", entry::CHECK_CALLS, SUCCESS)
        && run("entry", entry::SINGLE_STEP, DEBUG)
}

/// Without preemption, the first program would keep the CPU until it is done.
pub fn preemption() -> bool {
    /// Those of the programs that start first and must end last.
    const MOST_ROUNDS: [u64; 2] = [240_000_000; 2];
    const ROUNDS: [u64; 3] = [40_000_000, 80_000_000, 80_000_000];
    const FEWEST_TICKS: u64 = 20;
    const NAPS: usize = 10;
    const LONGEST_NAPS: Duration = Duration::from_secs(5);
    let longest = MOST_ROUNDS.map(|rounds| start("spinner", rounds));
    let first_tick = time::ticks();
    let children = ROUNDS.map(|rounds| start("spinner", rounds));

    // A thread of the kernel gets its turn as well.
    let start = time::now();
    for _ in 0..NAPS {
        task::sleep(Duration::from_millis(10));
    }
    let naps = time::now().duration_since(start);
    let all_end = |children: &[Option<ProcessId>]| {
        children.iter().fold(true, |all_end, child| {
            all_end
                & child
                    .is_some_and(|child| ends_with(child, ExitStatus::Exited(spinner::EXIT_CODE)))
        })
    };
    let shorter_ones_end = all_end(&children);
    let ticks = time::ticks() - first_tick;
    let are_longest_running = longest.iter().flatten().all(|&child| process::is_running(child));
    if naps > LONGEST_NAPS || ticks < FEWEST_TICKS || !are_longest_running {
        error!(
            "user-preemption: {naps:?} of naps, {ticks} ticks, first ones run: {are_longest_running}"
        );
        return false;
    }
    shorter_ones_end && all_end(&longest)
}

pub fn registers() -> bool {
    let mut programs = Vec::new();
    for seed in 1..=4 {
        programs.push(("registers", seed, SUCCESS));
    }
    let children: Vec<_> =
        programs.iter().filter_map(|&(name, seed, _)| start(name, seed)).collect();
    // These start while the others keep the FPU full.
    for argument in 1..=20 {
        if !run("fresh", argument, ExitStatus::Exited(argument as i32)) {
            return false;
        }
        task::sleep(Duration::from_millis(20));
    }
    children.len() == programs.len()
        && children.into_iter().fold(true, |all_hold, child| all_hold & ends_with(child, SUCCESS))
        && run("fresh", 0, SUCCESS)
}

pub fn fuzz() -> bool {
    const FUZZERS: [u64; 3] = [0x1001, 0x1002, 0x1003];
    let run_all = |seeds: [u64; 3]| {
        let [first, second, third] =
            seeds.map(|seed| ("fuzz", seed, ExitStatus::Exited(fuzz::EXIT_CODE)));
        // The last two are bystanders: one with full registers, one with memory.
        run_together(&[
            first,
            second,
            third,
            ("registers", registers::ALONE | 9, SUCCESS),
            ("limits", limits::LEAVE_MEMORY, SUCCESS),
        ])
    };
    let Some(before) = Resources::after_peak() else { return false };
    run_all(FUZZERS) && before.come_back("random calls") && run("fresh", 3, ExitStatus::Exited(3))
}

/// Parents and children end in every order, by themselves and by exceptions, while others start.
pub fn storm() -> bool {
    const PARENTS: usize = 8;
    let Some(before) = Resources::after_peak() else { return false };
    let parents: [_; PARENTS] = core::array::from_fn(|index| {
        ("storm", storm::argument(storm::WAITING_PARENT, index as u32 + 1), SUCCESS)
    });
    run_together(&parents) && before.come_back("the storm")
}

pub fn limits() -> bool {
    let is_within_limits = run("limits", limits::MEMORY, SUCCESS)
        && run("limits", limits::CHILDREN, SUCCESS)
        && run("limits", limits::LEAVE_MEMORY, SUCCESS);
    let Some(before) = Resources::after_peak() else { return false };
    // The second one gets the frames that the first one has filled.
    is_within_limits
        && run("limits", limits::LEAVE_MEMORY, SUCCESS)
        && run("limits", limits::LEAVE_MEMORY, SUCCESS)
        && before.are_back("leaving memory behind")
        && map_without_frames()
        && before.are_back("mapping without memory")
        && fill_process_table()
}

/// Every free frame. Some come back with [`Self::release`], and the rest when this is dropped.
pub struct AllFrames(Vec<u64>);

impl AllFrames {
    pub fn take() -> Self {
        let mut frames = Vec::with_capacity(memory::free_frame_count() as usize);
        while let Some(frame) = memory::allocate_frame() {
            frames.push(frame);
        }
        Self(frames)
    }

    /// False if fewer than `count` were left.
    pub fn release(&mut self, count: usize) -> bool {
        let kept = self.0.len().saturating_sub(count);
        let is_enough = self.0.len() >= count;
        for frame in self.0.drain(kept..) {
            // SAFETY: `take` allocated the frame, and nothing has used it.
            unsafe { memory::free_frame(frame) };
        }
        is_enough
    }

    /// Releases frames one by one until a small program starts, and lets it run.
    pub fn release_until_start(&mut self) -> bool {
        let mut failures = 0;
        loop {
            let before = Resources::now();
            match process::spawn("hello", 0) {
                Ok(child) => return failures > 0 && ends_with(child, SUCCESS),
                Err(SpawnError::OutOfMemory) if before.are_back("a start without memory") => {
                    failures += 1;
                }
                Err(error) => {
                    error!("user: with {before:?}, a start gives {error:?}");
                    return false;
                }
            }
            if !self.release(1) {
                return false;
            }
        }
    }
}

impl Drop for AllFrames {
    fn drop(&mut self) {
        self.release(self.0.len());
    }
}

fn map_without_frames() -> bool {
    /// Enough for a larger program, but not for all that it may map.
    const MORE: usize = 300;
    /// Mirrors what the kernel keeps from processes.
    const RESERVED_FRAMES: u64 = 1024;
    let mut frames = AllFrames::take();
    if !frames.release_until_start() {
        return false;
    }
    let left = memory::free_frame_count();
    if left < RESERVED_FRAMES {
        error!("user-limits: a program started and left only {left} frames free");
        return false;
    }
    frames.release(MORE) && run("limits", limits::SCARCE_MEMORY, SUCCESS)
}

/// Leaves the table full of processes that sleep until the clock ends.
fn fill_process_table() -> bool {
    if !run("limits", limits::FILL_PROCESS_TABLE, SUCCESS) {
        return false;
    }
    // The program that has just ended was one of them.
    let last = start("exiter", exiter::argument(exiter::FOREVER, 0));
    let count = process::count();
    let result = process::spawn("hello", 0);
    if last.is_none() || count != PROCESSES || result != Err(SpawnError::LimitReached) {
        error!("user-limits: {count} processes, and one more gives {result:?}");
        return false;
    }
    let start: Instant = time::now();
    task::sleep(Duration::from_millis(50));
    info!("a full table and {:?} of sleep later", time::now().duration_since(start));
    process::count() == PROCESSES
}

/// Waits for an NMI from the host while a program runs.
pub fn wait_for_nmi(_name: &str) {
    if let Some(child) = start("spinner", spinner::FOREVER) {
        process::wait(child);
    }
}
