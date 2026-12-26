//! What the kernel's guest tests, the test programs in `user/` and the host agree on.
#![cfg_attr(not(test), no_std)]

pub mod files;
pub mod first_version;
mod violation;

pub use violation::{Access, Fault, Kind, Violation};

/// The programs in the kernel with the guest tests. The released one has none.
pub const TEST_PROGRAMS: [&str; 18] = [
    "entry",
    "exiter",
    "family",
    "file-calls",
    "file-work",
    "fresh",
    "fuzz",
    "guard",
    "hello",
    "holder",
    "limits",
    "pointers",
    "processes",
    "registers",
    "rounds",
    "spinner",
    "storm",
    "violator",
];

/// Arguments of `exiter`, which sleeps and then exits.
pub mod exiter {
    /// As the number of milliseconds: sleep until the clock ends.
    pub const FOREVER: u32 = u32::MAX;

    pub const fn argument(milliseconds: u32, code: i32) -> u64 {
        (milliseconds as u64) << 32 | code as u32 as u64
    }

    /// The milliseconds and the code.
    pub const fn from_argument(argument: u64) -> (u32, i32) {
        ((argument >> 32) as u32, argument as i32)
    }
}

/// Arguments of `family`, which starts programs. Except for the first, it ends without waiting for
/// its children.
pub mod family {
    /// Has every bit pattern that a truncated or sign-extended argument would lose.
    pub const CHECK_CALLS: u64 = 0x8123_4567_89ab_cdef;
    /// `STRANGER | id`: wait for the process with that id, which must not be a child.
    pub const STRANGER: u64 = 1 << 40;
    pub const LEAVE_RUNNING_CHILDREN: u64 = 1;
    pub const LEAVE_ENDED_CHILDREN: u64 = 2;
    /// Ends by an exception while children run.
    pub const DIE_WITH_CHILDREN: u64 = 3;
    /// Exits while a grandchild and its parent run.
    pub const LEAVE_GRANDCHILDREN: u64 = 4;
    pub const CHILD_COUNT: usize = 3;
}

/// Arguments of `entry`.
pub mod entry {
    /// Compares all registers around every call.
    pub const CHECK_CALLS: u64 = 0;
    /// Makes a call with the trap flag set.
    pub const SINGLE_STEP: u64 = 1;
}

/// Arguments of `guard`, which keeps data while its child commits violations. Any other argument is
/// one [`Violation`].
pub mod guard {
    pub const ALL_KINDS: u64 = 0;
    /// Also what is only a violation if the CPU has UMIP.
    pub const ALL_KINDS_WITH_UMIP: u64 = 4;
}

/// Arguments of `limits`.
pub mod limits {
    pub const MEMORY: u64 = 0;
    pub const CHILDREN: u64 = 1;
    /// Maps memory, uses it and exits with it.
    pub const LEAVE_MEMORY: u64 = 2;
    /// Fills the process table with processes that never end, and leaves them behind.
    pub const FILL_PROCESS_TABLE: u64 = 3;
    pub const FILLER: u64 = 4;
    /// Asks for more than the machine has free.
    pub const SCARCE_MEMORY: u64 = 5;
    /// Maps as much as it may and reads page 0.
    pub const FAULT_WITH_MEMORY: u64 = 6;
}

/// `registers` takes the seed of its values as its argument.
pub mod registers {
    /// Added to the seed if the other processes leave most of the CPU to this one.
    pub const ALONE: u64 = 1 << 32;
}

/// For `processes`, which plays scenarios with several processes.
pub mod processes {
    /// Where the kernel puts a copy, because only a file can be started with arguments.
    pub const FILE: &str = "/bin/processes";
    /// Mirrors how many the kernel has.
    pub const PIPES: usize = 64;
    /// Mirrored as well: those that only `init` and the first process of a session can make.
    pub const RESERVED_PIPES: usize = 8;

    pub const ROUNDS_OF_OBJECTS: usize = 12;

    /// Arguments of the first process.
    pub mod scenario {
        pub const START: u64 = 0;
        pub const PIPES: u64 = 1;
        pub const PIPES_WITHOUT_MEMORY: u64 = 2;
        pub const TERMINATE: u64 = 3;
        /// `TERMINATE_STRANGER | id`: tries to end a process of another user.
        pub const TERMINATE_STRANGER: u64 = 1 << 32;
        pub const BOMB: u64 = 4;
        pub const LEAKS: u64 = 5;
        pub const INIT: u64 = 6;
        pub const CALLS: u64 = 7;
        /// The kernel presses the keys for the ones with the terminal.
        pub const TERMINAL_LINES: u64 = 8;
        pub const TERMINAL_INTERRUPTED: u64 = 9;
        pub const TERMINAL_CHILDREN: u64 = 10;
        pub const TERMINAL_BACKGROUND: u64 = 11;
        pub const SHARE_OF_TERMINAL: u64 = 12;
        pub const SHARE_OF_LOG: u64 = 13;
        pub const TERMINAL_WRITER: u64 = 14;
        pub const NETWORK_CALLS: u64 = 15;
        pub const NETWORK_LEAKS: u64 = 16;
        pub const NETWORK_IDLE: u64 = 17;
        pub const DESKTOP_CALLS: u64 = 18;
        /// In each of [`super::ROUNDS_OF_OBJECTS`] one program crashes.
        pub const OBJECTS: u64 = 19;
        pub const USERS: u64 = 20;
    }

    /// The keys that `TERMINAL_LINES` needs, in an order that its reads follow.
    pub const TYPED: &[u8] = b"helo\x1b[Dl\r\
        first\rsecond\r\x1b[A\x1b[A\r\x04abcdefg\rkept\r\x1b[A\r";
    /// What the terminal shows then.
    pub const SHOWN: &[u8] = b"helo\x08lo\x08\nfirst\nsecond\n\
        second\x08\x08\x08\x08\x08\x08first\x1b\nabcdefg\nkept\n\nend\n";
    /// Ends `TERMINAL_CHILDREN`.
    pub const LAST_LINE: &str = "over";
    /// What [`scenario::TERMINAL_WRITER`] writes, many times what the terminal keeps.
    pub fn long_output() -> impl Iterator<Item = u8> {
        const LENGTH: usize = 100_000;
        const LINE: usize = 64;
        (0..LENGTH).map(|index| match index % LINE {
            0 => b'\n',
            _ => b'!' + (index / 7 % 90) as u8,
        })
    }
}

/// Arguments of `spinner`, which computes without calls.
pub mod spinner {
    /// Any other argument is the number of rounds to spin before it exits.
    pub const FOREVER: u64 = 0;
    pub const STARTED: &str = "spinning";
    /// In `r15` while it spins.
    pub const PATTERN: u64 = 0x5b17_7e57_0dd5_ba11;
    pub const EXIT_CODE: i32 = 77;
}

/// Arguments of `storm`, which starts copies of itself.
pub mod storm {
    /// As the number of generations: start families and wait for them, over and over.
    pub const WAITING_PARENT: u32 = 0;

    /// `generations` counts the process itself. The seed decides what it does.
    pub const fn argument(generations: u32, seed: u32) -> u64 {
        (generations as u64) << 32 | seed as u64
    }

    /// The generations and the seed.
    pub const fn from_argument(argument: u64) -> (u32, u32) {
        ((argument >> 32) as u32, argument as u32)
    }
}

/// The text of `pointers` that lies across two pages.
pub const PAGE_CROSSING_TEXT: &str = "this text crosses a page";
/// `pointers` logs all bytes in lines of this length.
pub const BYTES_PER_LINE: usize = 64;
/// The name that `pointers` uses at a kernel address. A kernel that reads it there finds a program.
pub const PLANTED_NAME: &str = "hello";

/// `fuzz` takes the seed as its argument.
pub mod fuzz {
    pub const EXIT_CODE: i32 = 55;
}
