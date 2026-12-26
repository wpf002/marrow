//! Global state of a program.

use core::cell::RefCell;

/// A value in a static, for programs, which have one thread.
pub struct Single<T>(RefCell<T>);

// SAFETY: a process has only one thread, and the kernel never calls into it.
unsafe impl<T> Sync for Single<T> {}

impl<T> Single<T> {
    pub const fn new(value: T) -> Self {
        Self(RefCell::new(value))
    }

    /// Panics if `action` uses the same value again.
    pub fn with<R>(&self, action: impl FnOnce(&mut T) -> R) -> R {
        action(&mut self.0.borrow_mut())
    }
}
