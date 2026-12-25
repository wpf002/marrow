//! What each interrupt vector from 32 up does. Handlers run with interrupts disabled and never log.

use crate::arch::apic;
use crate::task::WaitQueue;
use crate::{task, time};
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use core::time::Duration;

/// Devices share these vectors, in the priority classes below the timer's.
const FIRST_LINE_VECTOR: u8 = 0x40;
const LINE_COUNT: usize = 32;

/// The local APIC holds back vectors with a lower or equal upper half while one is in service.
pub const TIMER_VECTOR: u8 = 0xe0;
/// Raised by software only.
pub const RESCHEDULE_VECTOR: u8 = 0xe1;
/// For an interrupt that went away before the CPU accepted it.
pub const SPURIOUS_VECTOR: u8 = 0xff;

static LINES: [InterruptLine; LINE_COUNT] = {
    let mut lines = [const { InterruptLine::new(0) }; LINE_COUNT];
    let mut index = 0;
    while index < LINE_COUNT {
        lines[index] = InterruptLine::new(FIRST_LINE_VECTOR + index as u8);
        index += 1;
    }
    lines
};
/// Lines below this one are in use.
static USED_LINES: AtomicUsize = AtomicUsize::new(0);

static SPURIOUS_COUNT: AtomicU64 = AtomicU64::new(0);
static STRAY_COUNT: AtomicU64 = AtomicU64::new(0);

/// An interrupt of one device. The handler only wakes the threads that wait for it, and those do the
/// work.
pub struct InterruptLine {
    vector: u8,
    count: AtomicU64,
    waiters: WaitQueue,
}

impl InterruptLine {
    const fn new(vector: u8) -> Self {
        Self { vector, count: AtomicU64::new(0), waiters: WaitQueue::new() }
    }

    /// Returns a line that nothing else uses, or `None` if there is none left. Lines are never given
    /// back.
    pub fn allocate() -> Option<&'static Self> {
        let next = |used| (used < LINE_COUNT).then_some(used + 1);
        let index = USED_LINES.fetch_update(Ordering::Relaxed, Ordering::Relaxed, next).ok()?;
        Some(&LINES[index])
    }

    pub fn vector(&self) -> u8 {
        self.vector
    }

    /// How often the interrupt has arrived.
    pub fn count(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }

    /// Waits until `condition` holds, or until the first tick after `timeout`. It is checked at once
    /// and after every interrupt, with interrupts masked. Returns its last result.
    ///
    /// The condition should look at what the device has done and not at [`Self::count`], because an
    /// interrupt can come before the wait starts. A lost interrupt then costs only the timeout.
    pub fn wait_until(&self, timeout: Duration, condition: impl FnMut() -> bool) -> bool {
        self.waiters.wait_until_timeout(timeout, condition)
    }

    /// Makes all waiting threads check their conditions, as an interrupt does.
    pub fn wake_waiters(&self) {
        self.waiters.wake_all();
    }

    fn handle(&self) {
        // Messages are edges, so ending the interrupt first loses none and doesn't repeat it.
        apic::end_of_interrupt();
        self.count.fetch_add(1, Ordering::Relaxed);
        self.waiters.wake_all();
        // The driver's thread shouldn't have to wait for the end of the running thread's slice.
        task::on_reschedule();
    }
}

fn used_line(vector: u8) -> Option<&'static InterruptLine> {
    let index = usize::from(vector.checked_sub(FIRST_LINE_VECTOR)?);
    LINES[..USED_LINES.load(Ordering::Relaxed)].get(index)
}

/// Called by the entry code for every vector from 32 up.
pub fn dispatch(vector: u64) {
    match vector as u8 {
        TIMER_VECTOR => {
            // Comes first, because the scheduler may switch to another thread and return much
            // later. Until then, no further tick would arrive.
            apic::end_of_interrupt();
            time::count_tick();
            task::on_timer_tick();
        }
        RESCHEDULE_VECTOR => task::on_reschedule(),
        SPURIOUS_VECTOR => {
            SPURIOUS_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        other => match used_line(other) {
            Some(line) => line.handle(),
            None => handle_stray(other),
        },
    }
}

/// Nothing raises these on purpose, but the firmware may have left one pending. Only those that
/// came through the local APIC need an end-of-interrupt. For another it would end the wrong one.
fn handle_stray(vector: u8) {
    STRAY_COUNT.fetch_add(1, Ordering::Relaxed);
    if apic::is_in_service(vector) {
        apic::end_of_interrupt();
    }
}

pub fn spurious_count() -> u64 {
    SPURIOUS_COUNT.load(Ordering::Relaxed)
}

pub fn stray_count() -> u64 {
    STRAY_COUNT.load(Ordering::Relaxed)
}
