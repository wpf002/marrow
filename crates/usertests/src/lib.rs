//! What the kernel's guest tests, the test programs in `user/` and the host agree on.
#![cfg_attr(not(test), no_std)]

/// The programs that only a kernel with the guest tests holds, besides those of the released one.
pub const TEST_PROGRAMS: [&str; 0] = [];
