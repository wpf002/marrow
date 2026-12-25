//! Threads that wait for a condition.

use super::table::{ThreadQueue, WaitChannel};
use super::threads::{SCHEDULER, assert_may_block, switch};
use crate::sync::SpinLock;
use crate::{arch, time};
use core::time::Duration;

/// Whoever makes the condition true wakes the queue afterwards. Threads and interrupt handlers may
/// do that, also while they hold a lock.
///
/// A thread borrows the queue while it waits, so the queue can't go away meanwhile.
pub struct WaitQueue {
    waiting: SpinLock<ThreadQueue>,
}

impl WaitQueue {
    pub const fn new() -> Self {
        Self { waiting: SpinLock::new(ThreadQueue::EMPTY) }
    }

    /// Returns once `condition` has returned true. It is checked at once and after each wakeup.
    ///
    /// Interrupts are masked from the check until the thread is in the queue, so no wakeup is lost
    /// in between. The condition should therefore be quick, and it must not wait itself. What it
    /// does in the call that returns true, such as taking an item, no other thread can interfere
    /// with.
    pub fn wait_until(&self, mut condition: impl FnMut() -> bool) {
        assert_may_block();
        arch::disable_interrupts();
        while !condition() {
            self.enqueue_current();
            switch();
        }
        arch::enable_interrupts();
    }

    /// As [`Self::wait_until`], but gives up at the first tick after `timeout`. Returns the last
    /// result of `condition`.
    pub fn wait_until_timeout(
        &self,
        timeout: Duration,
        mut condition: impl FnMut() -> bool,
    ) -> bool {
        let deadline = time::now() + timeout;
        assert_may_block();
        arch::disable_interrupts();
        let mut holds = condition();
        while !holds && time::now() < deadline {
            SCHEDULER.lock().wait_on_channel_until(self.channel(), deadline);
            switch();
            holds = condition();
        }
        arch::enable_interrupts();
        holds
    }

    fn channel(&self) -> WaitChannel {
        WaitChannel((&raw const *self).addr())
    }

    fn enqueue_current(&self) {
        let mut waiting = self.waiting.lock();
        SCHEDULER.lock().wait_in(&mut waiting);
    }

    /// Wakes the thread that has waited longest. Its condition may be false again by the time it
    /// runs, and then it goes to the back of the queue. Threads that wait for different conditions
    /// in one queue need [`Self::wake_all`]. A thread that waits with a timeout is woken only if none
    /// waits without.
    pub fn wake_one(&self) {
        let mut waiting = self.waiting.lock();
        let mut scheduler = SCHEDULER.lock();
        if !scheduler.wake_one(&mut waiting) {
            scheduler.wake_sleeper(self.channel());
        }
    }

    pub fn wake_all(&self) {
        let mut waiting = self.waiting.lock();
        let mut scheduler = SCHEDULER.lock();
        while scheduler.wake_one(&mut waiting) || scheduler.wake_sleeper(self.channel()) {}
    }
}

impl Default for WaitQueue {
    fn default() -> Self {
        Self::new()
    }
}
