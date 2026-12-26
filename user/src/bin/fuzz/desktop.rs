//! The calls for channels, shared memory, polling, the display, terminals of windows and users.

use abi::layout::{PAGE_SIZE, SHARED_END, SHARED_START};
use abi::{
    Call, Error, FileKind, Mode, RawDisplay, RawFileStatus, RawPair, RawPollEntry, RawRectangle,
    Readiness, limits,
};
use user::system;

use crate::program::{Fuzzer, SCRATCH};

const NOTHING_ATTACHED: u64 = u32::MAX as u64;
/// Larger objects would leave no memory to the programs that run at the same time.
const LARGEST_OBJECT: u64 = 1024 * 1024;
/// A terminal that can be written has room for this much. A longer text can wait in the middle.
const ALWAYS_WRITTEN_AT_ONCE: u64 = 100;
const LONGEST_POLL: u64 = 1_000_000;

/// Descriptors that stay open, so that enough calls have something to work with.
pub struct Desk {
    left: u64,
    right: u64,
    window: u64,
    terminal: u64,
    memory: u64,
    /// The size of the screen and an object with all its pixels.
    screen: RawDisplay,
    pixels: u64,
    /// The last display, unless something else has its descriptor by now.
    display: u64,
    last_mapping: u64,
}

fn call<const COUNT: usize>(call: Call, arguments: [u64; COUNT]) -> Result<u64, Error> {
    // SAFETY: the callers below give memory of their own or of `SCRATCH` that is large enough.
    unsafe { system::call(call, arguments) }
}

fn make_pair(maker: Call, size: [u64; 2]) -> [u64; 2] {
    let mut ends = RawPair::default();
    let address = &raw mut ends as u64;
    let made = match maker {
        Call::CreateTerminal => call(maker, [size[0], size[1], address]),
        _ => call(maker, [address]),
    };
    made.expect("the first descriptors are free");
    [ends.first.into(), ends.second.into()]
}

/// The size of the screen, which only the system can learn. Another program can have the display for
/// a while.
fn screen_size() -> RawDisplay {
    let mut size = RawDisplay::default();
    loop {
        match call(Call::OpenDisplay, [&raw mut size as u64]) {
            Ok(display) => {
                call(Call::Close, [display]).expect("the display is open");
                return size;
            }
            Err(Error::NotPermitted) => return RawDisplay { width: 64, height: 64 },
            Err(error) => assert_eq!(error, Error::Busy),
        }
        call(Call::Sleep, [LONGEST_POLL]).expect("anybody can sleep");
    }
}

impl Desk {
    pub fn new() -> Self {
        let screen = screen_size();
        let make = |bytes| call(Call::CreateSharedMemory, [bytes]).expect("there is memory");
        let [left, right] = make_pair(Call::CreateChannel, [0; 2]);
        let [window, terminal] = make_pair(Call::CreateTerminal, [80, 25]);
        let pixels = make(u64::from(screen.width) * u64::from(screen.height) * 4);
        let memory = make(PAGE_SIZE);
        Self { left, right, window, terminal, memory, screen, pixels, display: 0, last_mapping: 0 }
    }

    pub fn needs(&self, descriptor: u64) -> bool {
        [self.left, self.right, self.window, self.terminal, self.memory, self.pixels]
            .contains(&descriptor)
    }
}

/// Whether a call would wait for a terminal, whose other side only this program could use.
pub fn would_wait_for_terminal(number: Call, [descriptor, _, length, ..]: &[u64; 6]) -> bool {
    let wanted = match number {
        Call::Read | Call::ReadLine | Call::ReadSecret => Readiness::READABLE,
        Call::Write => Readiness::WRITABLE,
        _ => return false,
    };
    let mut status = RawFileStatus::default();
    let is_terminal = call(Call::StatusOfOpen, [*descriptor, &raw mut status as u64]).is_ok()
        && [FileKind::Terminal as u64, FileKind::TerminalWindow as u64].contains(&status.kind);
    if !is_terminal {
        return false;
    }
    let mut entry =
        RawPollEntry { descriptor: *descriptor as u32, wanted: wanted.bits(), ready: 0 };
    call(Call::Poll, [&raw mut entry as u64, 1, 0]).expect("terminals can be waited for");
    let is_long = number == Call::Write && *length > ALWAYS_WRITTEN_AT_ONCE;
    is_long || entry.ready & wanted.bits() == 0
}

/// True for calls that would stop the programs or take what they need.
pub fn would_harm(number: Call, arguments: &[u64; 6]) -> bool {
    match number {
        Call::Poll => arguments[2] > LONGEST_POLL,
        Call::CreateSharedMemory => {
            // Whatever is above the limit is refused.
            arguments[0] > LARGEST_OBJECT && arguments[0] <= limits::SHARED_BYTES
        }
        _ => false,
    }
}

/// The address and length of what a call writes to.
pub fn written_memory(call: Call, arguments: &[u64; 6]) -> Option<(u64, u64)> {
    let [first, second, third, ..] = *arguments;
    let entry_bytes = size_of::<RawPollEntry>() as u64;
    let event_bytes = size_of::<abi::RawInputEvent>() as u64;
    match call {
        Call::Poll => Some((first, second.min(limits::POLL_ENTRIES as u64) * entry_bytes)),
        Call::CreateChannel | Call::OpenDisplay => Some((first, size_of::<RawPair>() as u64)),
        Call::CreateTerminal => Some((third, size_of::<RawPair>() as u64)),
        Call::Receive => Some((second, limits::MESSAGE_BYTES as u64)),
        Call::ReadInput => Some((second, third.min(limits::INPUT_EVENTS as u64) * event_bytes)),
        Call::ReadSecret => Some((second, third.min(limits::TRANSFER_BYTES as u64))),
        Call::Random => Some((first, second.min(limits::RANDOM_BYTES as u64))),
        _ => None,
    }
}

impl Fuzzer {
    /// The descriptor for a call that takes any kind that programs can read or write.
    pub fn stream(&mut self, call: Call, descriptor: u64) -> u64 {
        let Desk { window, terminal, .. } = self.desk;
        if call != Call::Write && self.random.below(2) == 0 {
            self.type_a_line();
        }
        let is_for_programs = matches!(call, Call::ReadLine | Call::ReadSecret);
        let other = if is_for_programs { terminal } else { descriptor };
        self.pick([other, other, window, terminal])
    }

    fn type_a_line(&self) {
        let line = b"line\r";
        let arguments = [self.desk.window, line.as_ptr() as u64, line.len() as u64];
        assert_eq!(call(Call::Write, arguments), Ok(line.len() as u64));
    }

    /// Replaces arguments with some that could make the call succeed.
    pub fn make_desktop_call_plausible(
        &mut self,
        call: Call,
        scratch: u64,
        arguments: &mut [u64; 6],
    ) {
        let Desk { left, right, window, terminal, memory, pixels, display, last_mapping, .. } =
            self.desk;
        let [first, second, third, fourth, ..] = arguments;
        match call {
            Call::Poll => {
                let chosen = self.pick([left, right, window, terminal, display]);
                let wanted = self.random.below(8) as u16;
                let entry = RawPollEntry { descriptor: chosen as u32, wanted, ready: 0 };
                [*first, *second] = [self.put(entry), 1];
                *third = self.pick([0, LONGEST_POLL]);
            }
            Call::CreateChannel | Call::OpenDisplay => *first = scratch,
            Call::Send => {
                [*first, *second] = [self.pick([left, right]), scratch];
                *third = self.random.below(limits::MESSAGE_BYTES as u64 + 2);
                *fourth = self.pick([memory, NOTHING_ATTACHED, NOTHING_ATTACHED, left]);
            }
            Call::Receive => {
                // The attached descriptor goes to the other page of the scratch memory.
                *first = self.pick([left, right]);
                [*second, *third] = [&raw const SCRATCH as u64, scratch + PAGE_SIZE / 2];
            }
            Call::CreateSharedMemory => *first = self.random.below(4 * PAGE_SIZE),
            Call::MapSharedMemory => [*first, *second] = [memory, self.random.below(3)],
            Call::UnmapSharedMemory => *first = last_mapping,
            Call::Present => {
                let RawDisplay { width, height } = self.desk.screen;
                let part = 1 + self.random.below(8) as u32;
                let rectangle =
                    RawRectangle { x: width / part, y: 0, width: width / 8, height: height / 8 };
                [*first, *second] = [display, self.pick([pixels, pixels, pixels, memory])];
                [*third, *fourth] = [self.put(rectangle), 1];
            }
            Call::ReadInput => {
                [*first, *second, *third] = [display, scratch, self.random.below(66)];
            }
            Call::CreateTerminal => {
                [*first, *second] = [self.random.below(300), 1 + self.random.below(100)];
                *third = scratch;
            }
            Call::ResizeTerminal => {
                let size = [self.random.below(300), 1 + self.random.below(100)];
                [*first, *second, *third] =
                    [self.pick([window, window, terminal]), size[0], size[1]];
            }
            Call::ReadSecret => {
                [*first, *second] = [self.stream(call, terminal), scratch];
                *third = self.random.below(100);
            }
            Call::SetAccess => {
                [*first, *second] = self.path();
                *third = self.pick([u32::MAX.into(), 0, 1000]);
                *fourth = self.pick([u32::MAX.into(), Mode::PROGRAM.bits().into(), *fourth]);
            }
            Call::Random => {
                [*first, *second] = [scratch, self.random.below(limits::RANDOM_BYTES as u64 + 2)];
            }
            _ => {}
        }
    }

    /// Puts a value at the start of the scratch memory and returns its address.
    fn put<T>(&mut self, value: T) -> u64 {
        let place = &raw mut SCRATCH;
        // SAFETY: the value fits, any address is good enough for this, and only calls use the memory
        // otherwise.
        unsafe { place.cast::<T>().write_unaligned(value) };
        place as u64
    }

    pub fn check_desktop_call(&mut self, call: Call, value: u64, arguments: &[u64; 6]) {
        let [first, second, third, ..] = *arguments;
        let is_descriptor = value < limits::OPEN_FILES as u64;
        match call {
            Call::Poll => assert!(value <= second),
            Call::Receive => assert!((1..=limits::MESSAGE_BYTES as u64).contains(&value)),
            Call::CreateSharedMemory => assert!(is_descriptor && first > 0),
            Call::MapSharedMemory => {
                assert!(value.is_multiple_of(PAGE_SIZE) && second <= 1);
                assert!((SHARED_START..SHARED_END).contains(&value));
                self.desk.last_mapping = value;
            }
            Call::OpenDisplay => {
                assert!(is_descriptor);
                self.desk.display = value;
            }
            Call::ReadInput => assert!(value <= third.min(limits::INPUT_EVENTS as u64)),
            Call::UserId => assert_eq!(value as u32, self.user),
            Call::CreateChannel
            | Call::Send
            | Call::UnmapSharedMemory
            | Call::Present
            | Call::CreateTerminal
            | Call::ResizeTerminal
            | Call::SetAccess
            | Call::Random => assert_eq!(value, 0),
            _ => self.check_network_call(call, value, arguments),
        }
    }

    /// The descriptor that a call closes: any one, but the display more often.
    pub fn closable(&mut self) -> u64 {
        let any = self.random.below(limits::OPEN_FILES as u64);
        self.pick([any, any, any, self.desk.display])
    }
}
