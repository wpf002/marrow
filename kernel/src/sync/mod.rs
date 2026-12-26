//! Locks for state shared across the kernel.
//!
//! On the kernel's one CPU a holder can't be switched away, so no thread ever waits for another
//! one's lock, and the order of nested locks can't cause a deadlock. What can is a context that
//! takes a lock it holds already. That panics, because waiting would never end.
//!
//! Locks are nevertheless taken in one order: the terminal, the processes, the open files or the
//! pipes or the network, a wait queue, the scheduler, the kernel heap, the address space, the log's outputs. The stack slots' lock is held with no other. Logging under a
//! [`SpinLock`] keeps interrupts masked for the whole line, so only the boot does it. A thread must
//! not give up the CPU while it holds any of these locks, which the scheduler asserts.
//!
//! [`crate::task::sleep_lock::SleepLock`] is for code that waits for a device while it holds the
//! lock. Its waiters sleep, so there the order matters: the lock for loading a program, then the
//! one of the root filesystem, then any of those above.

pub mod cpu;

use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};

/// Keeps other contexts on the CPU from running while a lock is held.
pub trait Exclusion {
    fn enter();
    fn leave();
}

/// Masks interrupts, which also prevents preemption. Does nothing on the host, where the lock
/// alone keeps threads apart.
pub struct MaskInterrupts;

impl Exclusion for MaskInterrupts {
    fn enter() {
        #[cfg(target_os = "none")]
        cpu::mask_interrupts();
    }

    fn leave() {
        #[cfg(target_os = "none")]
        cpu::unmask_interrupts();
    }
}

/// Disables preemption and leaves interrupts enabled. Does nothing on the host.
pub struct DisablePreemption;

impl Exclusion for DisablePreemption {
    fn enter() {
        #[cfg(target_os = "none")]
        cpu::disable_preemption();
    }

    fn leave() {
        #[cfg(target_os = "none")]
        cpu::enable_preemption();
    }
}

/// For state that interrupt handlers may use too, held for a short time.
pub type SpinLock<T> = Lock<T, MaskInterrupts>;

/// For state that is held for long, such as while a line goes out on serial. An interrupt handler
/// may only use [`Lock::try_lock`], because the code it interrupted may hold the lock.
pub type ThreadLock<T> = Lock<T, DisablePreemption>;

pub struct Lock<T, E: Exclusion> {
    locked: AtomicBool,
    exclusion: PhantomData<fn() -> E>,
    value: UnsafeCell<T>,
}

// SAFETY: `locked` admits one guard at a time, so sharing the lock only ever hands the value from
// one context to the next, which `T: Send` allows.
unsafe impl<T: Send, E: Exclusion> Sync for Lock<T, E> {}

impl<T, E: Exclusion> Lock<T, E> {
    pub const fn new(value: T) -> Self {
        Self {
            locked: AtomicBool::new(false),
            exclusion: PhantomData,
            value: UnsafeCell::new(value),
        }
    }

    #[track_caller]
    pub fn lock(&self) -> LockGuard<'_, T, E> {
        loop {
            if let Some(guard) = self.try_lock() {
                return guard;
            }
            wait_for_release();
        }
    }

    pub fn try_lock(&self) -> Option<LockGuard<'_, T, E>> {
        E::enter();
        let was_free =
            self.locked.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_ok();
        if !was_free {
            E::leave();
        }
        was_free.then(|| LockGuard { lock: self })
    }
}

#[cfg(target_os = "none")]
#[track_caller]
fn wait_for_release() {
    panic!("deadlock: the lock is held by the code that wants it");
}

#[cfg(not(target_os = "none"))]
fn wait_for_release() {
    core::hint::spin_loop();
}

pub struct LockGuard<'a, T, E: Exclusion> {
    lock: &'a Lock<T, E>,
}

// SAFETY: sharing a guard only shares `&T`. Without this impl the guard would be `Sync` whenever
// `T: Send`, which is too weak for types such as `Cell`.
unsafe impl<T: Sync, E: Exclusion> Sync for LockGuard<'_, T, E> {}

impl<'a, T, E: Exclusion> LockGuard<'a, T, E> {
    /// Keeps the lock held forever, but not what it excludes, and returns the value for the rest of the lock's lifetime.
    pub fn leak(self) -> &'a mut T {
        let lock = self.lock;
        core::mem::forget(self);
        E::leave();
        // SAFETY: the forgotten guard never releases the lock, so no other reference can be made.
        unsafe { &mut *lock.value.get() }
    }
}

impl<T, E: Exclusion> Deref for LockGuard<'_, T, E> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: this guard holds the lock, so nothing else has a mutable reference.
        unsafe { &*self.lock.value.get() }
    }
}

impl<T, E: Exclusion> DerefMut for LockGuard<'_, T, E> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: this guard holds the lock and is borrowed mutably, so the reference is unique.
        unsafe { &mut *self.lock.value.get() }
    }
}

impl<T, E: Exclusion> Drop for LockGuard<'_, T, E> {
    fn drop(&mut self) {
        self.lock.locked.store(false, Ordering::Release);
        E::leave();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_lock_refuses_a_second_guard() {
        let lock = SpinLock::new(1);
        let mut guard = lock.lock();
        *guard = 2;
        assert!(lock.try_lock().is_none());
        drop(guard);
        assert_eq!(lock.try_lock().map(|guard| *guard), Some(2));
    }

    #[test]
    fn a_leaked_guard_keeps_the_lock_held() {
        let lock = SpinLock::new(5);
        let value = lock.lock().leak();
        *value += 1;
        assert!(lock.try_lock().is_none());
        assert_eq!(*value, 6);
    }

    #[test]
    fn threads_never_lose_an_update() {
        const THREADS: usize = 4;
        const INCREMENTS: usize = 10_000;
        let lock = SpinLock::new(0);
        std::thread::scope(|scope| {
            for _ in 0..THREADS {
                scope.spawn(|| (0..INCREMENTS).for_each(|_| *lock.lock() += 1));
            }
        });
        assert_eq!(*lock.lock(), THREADS * INCREMENTS);
    }
}
