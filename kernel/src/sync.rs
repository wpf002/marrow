//! A spin lock for state shared across the kernel.

use core::cell::UnsafeCell;
use core::hint::spin_loop;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};

/// Not reentrant: locking twice on one CPU never returns. An interrupt handler must use
/// [`SpinLock::try_lock`] for a lock that the code it interrupts may hold.
pub struct SpinLock<T> {
    locked: AtomicBool,
    value: UnsafeCell<T>,
}

// SAFETY: `locked` admits one guard at a time, so sharing the lock only ever hands the value from
// one context to the next, which `T: Send` allows.
unsafe impl<T: Send> Sync for SpinLock<T> {}

impl<T> SpinLock<T> {
    pub const fn new(value: T) -> Self {
        Self { locked: AtomicBool::new(false), value: UnsafeCell::new(value) }
    }

    pub fn lock(&self) -> SpinLockGuard<'_, T> {
        loop {
            if let Some(guard) = self.try_lock() {
                return guard;
            }
            while self.locked.load(Ordering::Relaxed) {
                spin_loop();
            }
        }
    }

    pub fn try_lock(&self) -> Option<SpinLockGuard<'_, T>> {
        self.locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
            .then(|| SpinLockGuard { lock: self })
    }
}

pub struct SpinLockGuard<'a, T> {
    lock: &'a SpinLock<T>,
}

// SAFETY: sharing a guard only shares `&T`. Without this impl the guard would be `Sync` whenever
// `T: Send`, which is too weak for types such as `Cell`.
unsafe impl<T: Sync> Sync for SpinLockGuard<'_, T> {}

impl<'a, T> SpinLockGuard<'a, T> {
    /// Keeps the lock held forever and returns the value for the rest of the lock's lifetime.
    pub fn leak(self) -> &'a mut T {
        let lock = self.lock;
        core::mem::forget(self);
        // SAFETY: the forgotten guard never releases the lock, so no other reference can be made.
        unsafe { &mut *lock.value.get() }
    }
}

impl<T> Deref for SpinLockGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: this guard holds the lock, so nothing else has a mutable reference.
        unsafe { &*self.lock.value.get() }
    }
}

impl<T> DerefMut for SpinLockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: this guard holds the lock and is borrowed mutably, so the reference is unique.
        unsafe { &mut *self.lock.value.get() }
    }
}

impl<T> Drop for SpinLockGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.locked.store(false, Ordering::Release);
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
