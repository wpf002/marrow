//! Kernel threads and the scheduler.

/// Called by the timer interrupt after its end-of-interrupt, with interrupts disabled.
pub fn on_timer_tick() {}

/// Called by the software interrupt that a thread raises to give up the CPU, with interrupts
/// disabled.
pub fn on_reschedule() {}
