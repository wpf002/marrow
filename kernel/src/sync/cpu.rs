//! What the CPU must not do while a lock is held: take interrupts, or switch to another thread.
//!
//! The kernel uses one CPU, so one instance of each type covers every lock.

use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Counts the reasons to keep interrupts masked, so that guards can be dropped in any order.
///
/// Changed only with interrupts masked. The instructions that mask and unmask them are compiler
/// barriers, so relaxed accesses are enough.
pub struct InterruptMask {
    depth: AtomicUsize,
    were_enabled: AtomicBool,
}

impl InterruptMask {
    pub const fn unheld() -> Self {
        Self { depth: AtomicUsize::new(0), were_enabled: AtomicBool::new(false) }
    }

    /// `were_enabled` tells the state before the caller masked interrupts. Only the outermost
    /// call's value counts, because the others find them masked.
    pub fn enter(&self, were_enabled: bool) {
        let depth = self.depth.load(Ordering::Relaxed);
        if depth == 0 {
            self.were_enabled.store(were_enabled, Ordering::Relaxed);
        }
        self.depth.store(depth + 1, Ordering::Relaxed);
    }

    /// Returns true if the caller must enable interrupts again.
    pub fn leave(&self) -> bool {
        let depth = self.depth.load(Ordering::Relaxed) - 1;
        self.depth.store(depth, Ordering::Relaxed);
        depth == 0 && self.were_enabled.load(Ordering::Relaxed)
    }

    pub fn is_held(&self) -> bool {
        self.depth.load(Ordering::Relaxed) > 0
    }
}

/// Counts the reasons to stay on the current thread, and remembers a switch that came due
/// meanwhile.
///
/// Interrupts stay enabled, so a handler may run between any two steps. Sequential consistency
/// keeps the compiler from moving one step across another.
pub struct PreemptionBlock {
    depth: AtomicUsize,
    is_switch_due: AtomicBool,
}

impl PreemptionBlock {
    pub const fn unheld() -> Self {
        Self { depth: AtomicUsize::new(0), is_switch_due: AtomicBool::new(false) }
    }

    pub fn enter(&self) {
        self.depth.fetch_add(1, Ordering::SeqCst);
    }

    /// Returns true if a switch came due and nothing prevents it any more.
    pub fn leave(&self) -> bool {
        self.depth.fetch_sub(1, Ordering::SeqCst) == 1 && self.is_switch_due.load(Ordering::SeqCst)
    }

    /// Called when a switch is due. Returns true if it must wait for the last [`Self::leave`].
    pub fn defer_switch(&self) -> bool {
        let is_deferred = self.is_held();
        self.is_switch_due.store(is_deferred, Ordering::SeqCst);
        is_deferred
    }

    pub fn is_held(&self) -> bool {
        self.depth.load(Ordering::SeqCst) > 0
    }
}

#[cfg(target_os = "none")]
pub use kernel_state::*;

#[cfg(target_os = "none")]
mod kernel_state {
    use super::{InterruptMask, PreemptionBlock};
    use crate::arch;

    static INTERRUPT_MASK: InterruptMask = InterruptMask::unheld();
    static PREEMPTION_BLOCK: PreemptionBlock = PreemptionBlock::unheld();

    pub fn mask_interrupts() {
        let were_enabled = arch::are_interrupts_enabled();
        arch::disable_interrupts();
        INTERRUPT_MASK.enter(were_enabled);
    }

    pub fn unmask_interrupts() {
        if INTERRUPT_MASK.leave() {
            arch::enable_interrupts();
        }
    }

    pub fn disable_preemption() {
        PREEMPTION_BLOCK.enter();
    }

    /// Makes up for a switch that came due meanwhile. With interrupts masked that is left to the
    /// next timer tick.
    pub fn enable_preemption() {
        if PREEMPTION_BLOCK.leave() && arch::are_interrupts_enabled() {
            arch::request_reschedule();
        }
    }

    pub fn defer_switch() -> bool {
        PREEMPTION_BLOCK.defer_switch()
    }

    /// Another thread that wanted the lock would find it held by one that isn't running.
    pub fn assert_no_lock_held() {
        assert!(
            !INTERRUPT_MASK.is_held() && !PREEMPTION_BLOCK.is_held(),
            "a thread gave up the CPU while it held a lock"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_leave_enables_interrupts() {
        let mask = InterruptMask::unheld();
        mask.enter(true);
        mask.enter(false);
        assert!(mask.is_held());
        assert!(!mask.leave());
        assert!(mask.is_held());
        assert!(mask.leave());
        assert!(!mask.is_held());
    }

    #[test]
    fn interrupts_that_were_masked_before_stay_masked() {
        let mask = InterruptMask::unheld();
        mask.enter(true);
        mask.leave();
        mask.enter(false);
        assert!(!mask.leave());
    }

    #[test]
    fn a_switch_waits_for_the_last_leave() {
        let block = PreemptionBlock::unheld();
        block.enter();
        block.enter();
        assert!(block.defer_switch());
        assert!(!block.leave());
        assert!(block.leave());
    }

    #[test]
    fn a_switch_that_need_not_wait_settles_an_earlier_one() {
        let block = PreemptionBlock::unheld();
        block.enter();
        assert!(!block.leave());
        block.enter();
        assert!(block.defer_switch());
        block.leave();
        assert!(!block.defer_switch());
        block.enter();
        assert!(!block.leave());
    }
}
