//! Repeatable pseudo-random numbers for tests on the host and in the guest.
#![no_std]

/// Marsaglia's xorshift generator with 64 bits of state.
pub struct Random {
    state: u64,
}

impl Random {
    /// `seed` must not be zero, which would only ever produce zeros.
    pub const fn new(seed: u64) -> Self {
        assert!(seed != 0, "the seed must not be zero");
        Self { state: seed }
    }

    pub fn next_number(&mut self) -> u64 {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        self.state
    }

    /// A number below `limit`, which must not be zero.
    pub fn below(&mut self, limit: u64) -> u64 {
        self.next_number() % limit
    }
}
