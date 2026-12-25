//! A lock for code that waits for a device while it holds it.

use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU64, Ordering};

#[cfg(target_os = "none")]
use super::WaitQueue;
#[cfg(not(target_os = "none"))]
use on_host::WaitQueue;

/// Threads that find it taken sleep, and get it in the order in which they came. The holder can be
/// preempted and can block. Interrupt handlers can't use it, and nobody can take it while holding a
/// lock from [`crate::sync`].
///
/// A thread that takes a lock it holds already sleeps forever.
pub struct SleepLock<T> {
    /// The number that the next thread gets.
    next: AtomicU64,
    /// The number of the thread that holds the lock, or that will be the next to do so.
    serving: AtomicU64,
    waiting: WaitQueue,
    value: UnsafeCell<T>,
}

// SAFETY: only the thread whose number is served has the guard, so sharing the lock only hands the
// value from one thread to the next, which `T: Send` allows.
unsafe impl<T: Send> Sync for SleepLock<T> {}

impl<T> SleepLock<T> {
    pub const fn new(value: T) -> Self {
        Self {
            next: AtomicU64::new(0),
            serving: AtomicU64::new(0),
            waiting: WaitQueue::new(),
            value: UnsafeCell::new(value),
        }
    }

    pub fn lock(&self) -> SleepLockGuard<'_, T> {
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        self.waiting.wait_until(|| self.serving.load(Ordering::Acquire) == number);
        SleepLockGuard { lock: self, stays_in_thread: PhantomData }
    }
}

pub struct SleepLockGuard<'a, T> {
    lock: &'a SleepLock<T>,
    /// Without this, threads could share a guard whose value they mustn't share.
    stays_in_thread: PhantomData<*mut T>,
}

impl<T> Deref for SleepLockGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: this guard holds the lock, so nothing else has a mutable reference.
        unsafe { &*self.lock.value.get() }
    }
}

impl<T> DerefMut for SleepLockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: this guard holds the lock and is borrowed mutably, so the reference is unique.
        unsafe { &mut *self.lock.value.get() }
    }
}

impl<T> Drop for SleepLockGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.serving.fetch_add(1, Ordering::Release);
        // Only one of them has the number that is served now.
        self.lock.waiting.wake_all();
    }
}

/// Spins in place of the scheduler.
#[cfg(not(target_os = "none"))]
mod on_host {
    pub struct WaitQueue;

    impl WaitQueue {
        pub const fn new() -> Self {
            Self
        }

        pub fn wait_until(&self, mut condition: impl FnMut() -> bool) {
            while !condition() {
                core::hint::spin_loop();
            }
        }

        pub fn wake_all(&self) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::thread;

    #[test]
    fn threads_never_lose_an_update() {
        const THREADS: usize = 4;
        const INCREMENTS: usize = 2_000;
        let lock = SleepLock::new(0);
        thread::scope(|scope| {
            for _ in 0..THREADS {
                scope.spawn(|| {
                    for _ in 0..INCREMENTS {
                        let mut guard = lock.lock();
                        let old = *guard;
                        thread::yield_now();
                        *guard = old + 1;
                    }
                });
            }
        });
        assert_eq!(*lock.lock(), THREADS * INCREMENTS);
    }

    #[test]
    fn threads_get_the_lock_in_the_order_in_which_they_came() {
        const THREADS: u64 = 5;
        let lock = SleepLock::new(());
        let order = Mutex::new(Vec::new());
        let guard = lock.lock();
        thread::scope(|scope| {
            for number in 0..THREADS {
                let (lock, order) = (&lock, &order);
                scope.spawn(move || {
                    let _guard = lock.lock();
                    order.lock().unwrap().push(number);
                });
                // The holder has the first number.
                while lock.next.load(Ordering::Relaxed) != number + 2 {
                    thread::yield_now();
                }
            }
            drop(guard);
        });
        assert_eq!(order.into_inner().unwrap(), (0..THREADS).collect::<Vec<_>>());
    }
}
