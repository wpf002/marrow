//! Hostile arguments for the calls that a desktop needs.

use crate::calls::{BAD_ADDRESSES, Hole};
use abi::layout::{IMAGE_START, PAGE_SIZE, STACK_TOP};
use abi::limits::{MESSAGE_BYTES, POLL_ENTRIES, RECTANGLES};
use abi::{
    Call, Error, OpenFlags, RawDisplay, RawInputEvent, RawPair, RawPollEntry, RawRectangle,
    SAME_MODE, SAME_USER,
};
use alloc::vec::Vec;
use user::channel::Channel;
use user::display::Display;
use user::files::File;
use user::shared_memory::SharedMemory;
use user::system;
use user::terminal::TerminalWindow;

const NOTHING_ATTACHED: u64 = u32::MAX as u64;
const NO_WAIT: u64 = 0;
const PATH: &str = "/";

/// A call with one argument left open.
type OpenCall<'a> = &'a dyn Fn(u64) -> Result<u64, Error>;

pub fn run() {
    let hole = Hole::new();
    let objects = Objects::new();
    let free = free_descriptors();
    results_need_writable_memory(&objects, &hole);
    arguments_must_be_readable(&objects, &hole);
    lengths_and_counts_are_checked(&objects);
    descriptors_must_be_of_the_right_kind(&objects);
    assert_eq!(free_descriptors(), free, "a refused call has left something open");
}

/// One descriptor of each kind.
struct Objects {
    channel: Channel,
    /// Has a message for `channel`, which every refused call must leave there.
    other: Channel,
    memory: SharedMemory,
    display: Display,
    window: TerminalWindow,
    side: File,
    file: File,
}

impl Objects {
    fn new() -> Self {
        let (channel, other) = Channel::pair().expect("there are free channels");
        let (window, side) = TerminalWindow::new(80, 25).expect("there are free terminals");
        let memory = SharedMemory::new(1).expect("there is enough memory");
        other.send(b"kept", Some(&memory)).expect("there is room");
        Self {
            channel,
            other,
            memory,
            display: Display::open().expect("the machine has a screen"),
            window,
            side,
            file: File::open("/", OpenFlags::READ).expect("the root is there"),
        }
    }
}

impl Drop for Objects {
    fn drop(&mut self) {
        let message = self.channel.receive().expect("the message is still there");
        assert!(message.bytes() == b"kept" && message.attached.is_some());
    }
}

fn free_descriptors() -> usize {
    let files: Vec<File> = core::iter::from_fn(|| File::open("/", OpenFlags::READ).ok()).collect();
    files.len()
}

fn try_call<const COUNT: usize>(which: Call, arguments: [u64; COUNT]) -> Result<u64, Error> {
    // SAFETY: every call here is one that the kernel must refuse, or it only gets addresses of memory
    // that nothing else uses.
    unsafe { system::call(which, arguments) }
}

fn results_need_writable_memory(objects: &Objects, hole: &Hole) {
    let channel = objects.channel.descriptor().into();
    let display = objects.display.descriptor().into();
    let scratch = hole.start;
    let calls: [(&str, usize, OpenCall); 8] = [
        ("channel", size_of::<RawPair>(), &|address| try_call(Call::CreateChannel, [address])),
        ("message", MESSAGE_BYTES, &|address| try_call(Call::Receive, [channel, address, scratch])),
        ("attached", size_of::<u32>(), &|address| {
            try_call(Call::Receive, [channel, scratch, address])
        }),
        ("display", size_of::<RawDisplay>(), &|address| try_call(Call::OpenDisplay, [address])),
        ("input", size_of::<RawInputEvent>(), &|address| {
            try_call(Call::ReadInput, [display, address, 1])
        }),
        ("terminal", size_of::<RawPair>(), &|address| {
            try_call(Call::CreateTerminal, [80, 25, address])
        }),
        ("random", 16, &|address| try_call(Call::Random, [address, 16])),
        ("poll", size_of::<RawPollEntry>(), &|address| try_call(Call::Poll, [address, 1, NO_WAIT])),
    ];
    for (name, size, write_to) in calls {
        // The code of the program can be read, but not written.
        let more =
            [IMAGE_START, STACK_TOP - 1, hole.address() - 1, hole.address() - size as u64 + 1];
        for address in BAD_ADDRESSES.into_iter().chain(more) {
            assert_eq!(write_to(address), Err(Error::BadAddress), "{name} to {address:#x}");
        }
    }
}

fn arguments_must_be_readable(objects: &Objects, hole: &Hole) {
    let channel = objects.other.descriptor().into();
    let (display, memory) =
        (objects.display.descriptor().into(), objects.memory.descriptor().into());
    let edge = [hole.address() - 1, hole.address()];
    for address in BAD_ADDRESSES.into_iter().chain(edge) {
        let refused = [
            try_call(Call::Send, [channel, address, 16, NOTHING_ATTACHED]),
            try_call(Call::Present, [display, memory, address, 1]),
            try_call(Call::SetAccess, [address, 2, SAME_USER.into(), SAME_MODE.into()]),
            try_call(Call::Poll, [address, 2, NO_WAIT]),
        ];
        assert_eq!(refused, [Err(Error::BadAddress); 4], "from {address:#x}");
    }
    // The secret of a terminal goes to memory that can be written, or the read never begins.
    let side = objects.side.descriptor();
    for address in BAD_ADDRESSES {
        assert_eq!(try_call(Call::ReadSecret, [side, address, 16]), Err(Error::BadAddress));
    }
}

fn lengths_and_counts_are_checked(objects: &Objects) {
    let scratch = system::map(2 * PAGE_SIZE).expect("there is memory") as u64;
    let channel = objects.other.descriptor().into();
    let (display, memory) =
        (objects.display.descriptor().into(), objects.memory.descriptor().into());
    // The product of the second of each pair and the size of an element passes the largest number.
    for count in [POLL_ENTRIES as u64 + 1, 1 << 61, 1 << 63, u64::MAX] {
        assert_eq!(try_call(Call::Poll, [scratch, count, NO_WAIT]), Err(Error::TooLong));
    }
    for count in [RECTANGLES as u64 + 1, 1 << 60, 1 << 63, u64::MAX] {
        let result = try_call(Call::Present, [display, memory, scratch, count]);
        assert_eq!(result, Err(Error::TooLong));
    }
    let one = size_of::<RawRectangle>() as u64;
    assert_eq!(
        try_call(Call::Present, [display, memory, scratch + 2 * PAGE_SIZE - one + 1, 1]),
        Err(Error::BadAddress)
    );
    for length in [MESSAGE_BYTES as u64 + 1, 1 << 32, 1 << 63, u64::MAX] {
        let result = try_call(Call::Send, [channel, scratch, length, NOTHING_ATTACHED]);
        assert_eq!(result, Err(Error::TooLong));
    }
    for length in [abi::limits::PATH_BYTES as u64 + 1, 1 << 63, u64::MAX] {
        let result = try_call(Call::SetAccess, [scratch, length, 0, 0]);
        assert_eq!(result, Err(Error::TooLong));
    }
    for length in [abi::limits::RANDOM_BYTES as u64 + 1, 1 << 63, u64::MAX] {
        assert_eq!(try_call(Call::Random, [scratch, length]), Err(Error::TooLong));
    }
    let (path, length) = (PATH.as_ptr() as u64, PATH.len() as u64);
    for (owner, mode) in [(1 << 32, 0), (u64::MAX, 0), (0, 0o1000), (0, 0o070), (0, 1 << 32)] {
        let result = try_call(Call::SetAccess, [path, length, owner, mode]);
        assert_eq!(result, Err(Error::InvalidArgument), "owner {owner:#x}, mode {mode:#o}");
    }
    assert_eq!(try_call(Call::Unmap, [scratch, 2 * PAGE_SIZE]), Ok(0));
}

fn descriptors_must_be_of_the_right_kind(objects: &Objects) {
    let scratch = system::map(PAGE_SIZE).expect("there is memory") as u64;
    let channel = u64::from(objects.channel.descriptor());
    let memory = u64::from(objects.memory.descriptor());
    let display = u64::from(objects.display.descriptor());
    let window = u64::from(objects.window.descriptor());
    let (side, file) = (objects.side.descriptor(), objects.file.descriptor());
    let missing = [31, 32, 1 << 31, NOTHING_ATTACHED, 1 << 32, channel | 1 << 32, u64::MAX];
    let calls: [(u64, OpenCall); 7] = [
        (channel, &|number| try_call(Call::Send, [number, scratch, 1, NOTHING_ATTACHED])),
        (channel, &|number| try_call(Call::Receive, [number, scratch, scratch + 512])),
        (memory, &|number| try_call(Call::MapSharedMemory, [number, 0])),
        (display, &|number| try_call(Call::Present, [number, memory, scratch, 0])),
        (memory, &|number| try_call(Call::Present, [display, number, scratch, 0])),
        (display, &|number| try_call(Call::ReadInput, [number, scratch, 1])),
        (window, &|number| try_call(Call::ResizeTerminal, [number, 80, 25])),
    ];
    for (index, (right, with)) in calls.iter().enumerate() {
        let kinds = [channel, memory, display, window, side, file];
        for number in kinds.into_iter().filter(|number| number != right).chain(missing) {
            assert_eq!(with(number), Err(Error::BadDescriptor), "call {index} with {number:#x}");
        }
    }
    for number in [channel, memory, display, window, file] {
        let result = try_call(Call::ReadSecret, [number, scratch, 16]);
        assert_eq!(result, Err(Error::NotTerminal), "{number}");
    }
    // Only a shared memory object goes with a message.
    let other = objects.other.descriptor().into();
    for attached in [channel, display, window, side, file, 31, 1 << 32, u64::MAX] {
        let result = try_call(Call::Send, [other, scratch, 1, attached]);
        assert_eq!(result, Err(Error::BadDescriptor), "with {attached:#x}");
    }
    assert_eq!(try_call(Call::Unmap, [scratch, PAGE_SIZE]), Ok(0));
}
