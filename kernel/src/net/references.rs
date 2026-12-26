//! How many descriptors lead to each socket, and how long calls may wait for it.

use core::time::Duration;

#[derive(Clone, Copy)]
struct Entry {
    references: usize,
    /// `None` waits without a limit.
    timeout: Option<Duration>,
}

/// The sockets of one kind. Their indexes come from the stack, which uses none again before the
/// socket is closed.
pub struct References<const COUNT: usize>([Entry; COUNT]);

impl<const COUNT: usize> References<COUNT> {
    pub const EMPTY: Self = Self([Entry { references: 0, timeout: None }; COUNT]);

    /// Adds a new socket with one reference and no time limit.
    pub fn add(&mut self, index: usize) {
        assert!(self.0[index].references == 0, "the socket is open already");
        self.0[index] = Entry { references: 1, timeout: None };
    }

    pub fn retain(&mut self, index: usize) {
        self.0[index].references += 1;
    }

    /// Returns whether that was the last one.
    pub fn release(&mut self, index: usize) -> bool {
        self.0[index].references -= 1;
        self.0[index].references == 0
    }

    pub fn timeout(&self, index: usize) -> Option<Duration> {
        self.0[index].timeout
    }

    pub fn set_timeout(&mut self, index: usize, timeout: Option<Duration>) {
        self.0[index].timeout = timeout;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_release_closes_and_a_new_socket_has_no_limit() {
        let mut references = References::<2>::EMPTY;
        references.add(1);
        references.set_timeout(1, Some(Duration::ZERO));
        references.retain(1);
        assert!(!references.release(1));
        assert_eq!(references.timeout(1), Some(Duration::ZERO));
        assert!(references.release(1));
        references.add(1);
        assert_eq!(references.timeout(1), None);
        assert!(references.release(1));
    }
}
