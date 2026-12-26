//! Makes random calls, most of them with values that are likely to hit a mistake.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod desktop;
#[cfg(target_os = "none")]
mod errors;
#[cfg(target_os = "none")]
mod network;

#[cfg(target_os = "none")]
mod program {
    use crate::desktop::{self, Desk, would_wait_for_terminal};
    use crate::errors::{is_possible, is_refused_to_users};
    use crate::network::LONGEST_NETWORK_WAIT;
    use abi::layout::{
        IMAGE_END, IMAGE_START, MAP_END, MAP_START, PAGE_SIZE, STACK_BOTTOM, STACK_TOP, USER_END,
    };
    use abi::{
        Call, Error, OpenFlags, RawDirectoryEntry, RawFileStatus, RawNetworkStatus, RawPipe,
        RawProcessEntry, RawSocketAddresses, RawStartRequest, SAME_USER, SYSTEM_USER,
        SocketAddress, StartFlags, decode_result, limits,
    };
    use user::files;
    use user::random::Random;
    use user::system;
    use user::testing::Pattern;
    use usertests::fuzz::EXIT_CODE;

    user::entry_point!(main);

    /// The only place where calls may write. The rest of this program relies on its memory.
    pub static mut SCRATCH: [u8; 2 * PAGE_SIZE as usize] = [0; 2 * PAGE_SIZE as usize];

    static ARGUMENT_BLOCK: [u8; limits::ARGUMENT_BYTES] = [b'a'; limits::ARGUMENT_BYTES];

    const CALL_COUNT: usize = Call::ALL.len();
    /// Each call must succeed and fail often enough, however many there are.
    const CALLS_PER_PROCESS: usize = 1000 * CALL_COUNT;
    /// So that most calls name something that exists.
    const KNOWN_CHILDREN: usize = 4;
    /// The programs that run at the same time share these files.
    const DIRECTORY: &str = "/fuzz";
    const PATHS: [&str; 14] = [
        "/",
        DIRECTORY,
        "/fuzz/a",
        "/fuzz/b",
        "/fuzz/c",
        "/fuzz/d",
        "/fuzz/e",
        "/fuzz/f",
        "/fuzz/a/a",
        "/fuzz/a/b",
        "/fuzz/a/c",
        "/fuzz/b/a",
        "/fuzz/b/b",
        "/fuzz/b/c",
    ];
    const PROGRAM_FILE: &str = "/bin/hello";

    /// An end of a pipe among the descriptors of this program.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum PipeEnd {
        /// With the number of its pipe.
        Reader(usize),
        Writer(usize),
    }

    /// What this program knows about its descriptors, so that it doesn't wait for itself.
    struct Pipes {
        ends: [Option<PipeEnd>; limits::OPEN_FILES],
        /// Bytes in each pipe.
        held: [u64; limits::OPEN_FILES],
    }

    impl Pipes {
        fn end(&self, descriptor: u64) -> Option<PipeEnd> {
            *self.ends.get(usize::try_from(descriptor).ok()?)?
        }

        /// Whether a call would wait until this program itself does something.
        fn would_wait(&self, call: Call, [descriptor, _, length, ..]: &[u64; 6]) -> bool {
            let length = (*length).min(limits::TRANSFER_BYTES as u64);
            match (call, self.end(*descriptor)) {
                (Call::Read, Some(PipeEnd::Reader(pipe))) => {
                    self.held[pipe] == 0 && self.ends.contains(&Some(PipeEnd::Writer(pipe)))
                }
                (Call::Write, Some(PipeEnd::Writer(pipe))) => {
                    self.held[pipe] + length > limits::PIPE_BYTES as u64
                        && self.ends.contains(&Some(PipeEnd::Reader(pipe)))
                }
                _ => false,
            }
        }

        fn add(&mut self, pipe: RawPipe) {
            let [reader, writer] = [pipe.reader as usize, pipe.writer as usize];
            let number = (0..limits::OPEN_FILES)
                .find(|&number| {
                    let ends = [Some(PipeEnd::Reader(number)), Some(PipeEnd::Writer(number))];
                    !self.ends.iter().any(|end| ends.contains(end))
                })
                .expect("each pipe that is left has a descriptor");
            assert!(self.ends[reader].is_none() && self.ends[writer].is_none());
            self.ends[reader] = Some(PipeEnd::Reader(number));
            self.ends[writer] = Some(PipeEnd::Writer(number));
            self.held[number] = 0;
        }

        /// Follows a read or write that has moved `count` bytes.
        fn moved(&mut self, descriptor: u64, count: u64) {
            match self.end(descriptor) {
                Some(PipeEnd::Reader(pipe)) => self.held[pipe] -= count,
                Some(PipeEnd::Writer(pipe)) => self.held[pipe] += count,
                None => {}
            }
        }
    }

    pub struct Fuzzer {
        /// Whom this program runs as.
        pub user: u32,
        pub desk: Desk,
        pub random: Random,
        children: [u64; KNOWN_CHILDREN],
        last_mapping: u64,
        /// The descriptor of the last open directory, unless something else has it by now.
        directory: u64,
        /// The same for the last open file.
        file: u64,
        /// The descriptor of the last listener at the meeting place, unless something else has it by now.
        pub listener: u64,
        /// The same for the last datagram socket there.
        pub datagram: u64,
        /// The same for the last connection.
        pub connection: u64,
        successes: [u32; CALL_COUNT],
        failures: [u32; CALL_COUNT],
        unknown: u32,
        has_filesystem: bool,
        pipes: Pipes,
        /// A child that has just started, and that the next call is to end.
        victim: Option<u64>,
    }

    /// The argument is the seed.
    fn main(seed: u64) -> i32 {
        let bystander = Pattern::map(2, seed);
        let has_filesystem = match files::make_directory(DIRECTORY) {
            Ok(()) | Err(Error::AlreadyExists) => true,
            Err(Error::NoFilesystem) => false,
            Err(error) => panic!("{error:?}"),
        };
        let (user, _) = system::user_id();
        let mut fuzzer = Fuzzer {
            user,
            desk: Desk::new(),
            random: Random::new(seed),
            children: [0; KNOWN_CHILDREN],
            last_mapping: 0,
            directory: 0,
            file: 0,
            listener: 0,
            datagram: 0,
            connection: 0,
            successes: [0; CALL_COUNT],
            failures: [0; CALL_COUNT],
            unknown: 0,
            has_filesystem,
            pipes: Pipes { ends: [None; limits::OPEN_FILES], held: [0; limits::OPEN_FILES] },
            victim: None,
        };
        let protected = bystander.address()..bystander.address() + 2 * PAGE_SIZE;
        let mut call_count = 0;
        while call_count < CALLS_PER_PROCESS {
            let (number, arguments) = fuzzer.choose();
            let would_wait = Call::from_number(number).is_some_and(|call| {
                fuzzer.pipes.would_wait(call, &arguments)
                    || would_wait_for_terminal(call, &arguments)
                    || call == Call::Close && fuzzer.desk.needs(arguments[0])
            });
            if would_wait || would_harm_this_program(number, &arguments, &protected) {
                continue;
            }
            fuzzer.make_call(number, arguments);
            call_count += 1;
            if call_count % 1000 == 0 {
                bystander.check();
            }
        }
        fuzzer.check_variety();
        EXIT_CODE
    }

    /// True for calls that are allowed and would end, stop or damage the program.
    fn would_harm_this_program(
        number: u64,
        arguments: &[u64; 6],
        protected: &core::ops::Range<u64>,
    ) -> bool {
        const LONGEST_SLEEP: u64 = 1000;
        /// The programs of a test have ids close to each other, and the system can end them all.
        const STARTED_TOGETHER: u64 = 8;
        let [first, second, third, fourth, ..] = arguments;
        let Some(call) = Call::from_number(number) else { return false };
        let written = written_memory(call, arguments);
        if written
            .is_some_and(|(address, length)| would_damage_this_program(address, length, protected))
        {
            return true;
        }
        match call {
            Call::Exit => true,
            Call::Terminate => first.abs_diff(system::process_id()) < STARTED_TOGETHER,
            Call::Sleep => *first > LONGEST_SLEEP,
            Call::Connect | Call::SetTimeout => *second > LONGEST_NETWORK_WAIT,
            Call::Resolve => *fourth > LONGEST_NETWORK_WAIT,
            Call::ReceiveFrom => {
                let length = (*third).min(limits::TRANSFER_BYTES as u64);
                would_damage_this_program(*second, length, protected)
            }
            Call::Receive => would_damage_this_program(*third, size_of::<u32>() as u64, protected),
            Call::Unmap => {
                let end = first.saturating_add(*second);
                *first < protected.end && end > protected.start
            }
            _ => desktop::would_harm(call, arguments),
        }
    }

    /// The address and length of what a call writes to.
    fn written_memory(call: Call, arguments: &[u64; 6]) -> Option<(u64, u64)> {
        let [first, second, third, ..] = *arguments;
        match call {
            Call::Wait => Some((second, size_of::<abi::RawExitStatus>() as u64)),
            Call::Read | Call::ReadLine => Some((second, third.min(limits::TRANSFER_BYTES as u64))),
            Call::WaitAny => Some((first, size_of::<abi::RawExitStatus>() as u64)),
            Call::Pipe => Some((first, size_of::<RawPipe>() as u64)),
            Call::NextProcess => Some((second, size_of::<RawProcessEntry>() as u64)),
            Call::Status => Some((third, size_of::<RawFileStatus>() as u64)),
            Call::StatusOfOpen => Some((second, size_of::<RawFileStatus>() as u64)),
            Call::ReadDirectory => Some((second, size_of::<RawDirectoryEntry>() as u64)),
            Call::Accept => Some((second, SocketAddress::BYTES as u64)),
            Call::ReceiveFrom => Some((arguments[3], SocketAddress::BYTES as u64)),
            Call::SocketAddresses => Some((second, size_of::<RawSocketAddresses>() as u64)),
            Call::Resolve => Some((third, size_of::<[u32; limits::RESOLVED_ADDRESSES]>() as u64)),
            Call::NetworkStatus => Some((first, size_of::<RawNetworkStatus>() as u64)),
            _ => desktop::written_memory(call, arguments),
        }
    }

    /// True if the range touches the image or the stack outside of the scratch memory. The map
    /// window holds nothing that matters but the bystander.
    fn would_damage_this_program(
        address: u64,
        length: u64,
        protected: &core::ops::Range<u64>,
    ) -> bool {
        let end = address.saturating_add(length);
        let scratch = &raw const SCRATCH as u64;
        let is_scratch = address >= scratch && end <= scratch + 2 * PAGE_SIZE;
        let touches = |range: core::ops::Range<u64>| address < range.end && end > range.start;
        !is_scratch
            && (touches(IMAGE_START..IMAGE_END)
                || touches(STACK_BOTTOM..STACK_TOP)
                || touches(protected.clone()))
    }

    impl Fuzzer {
        pub fn pick<const COUNT: usize>(&mut self, values: [u64; COUNT]) -> u64 {
            values[self.random.below(COUNT as u64) as usize]
        }

        fn choose(&mut self) -> (u64, [u64; 6]) {
            if let Some(child) = self.victim.take() {
                return (Call::Terminate as u64, [child, 0, 0, 0, 0, 0]);
            }
            // Many calls open something, and only this one closes it.
            let number = match self.random.below(16) {
                3 | 4 => Call::Close as u64,
                0 => self.random.next(),
                1 => self.random.below(CALL_COUNT as u64) | 1 << (32 + self.random.below(32)),
                2 => self.random.below(64),
                _ => self.random.below(CALL_COUNT as u64),
            };
            let mut arguments = core::array::from_fn(|_| self.value());
            if self.random.below(2) == 0 {
                self.make_plausible(number, &mut arguments);
            }
            (number, arguments)
        }

        fn address(&mut self) -> u64 {
            const NAME: &str = "hello";
            let base = self.pick([
                0,
                IMAGE_START,
                IMAGE_END,
                MAP_START,
                MAP_END,
                STACK_BOTTOM,
                STACK_TOP,
                USER_END,
                1 << 47,
                1 << 63,
                0xffff_8000_0000_0000,
                0xffff_8000_0010_0000,
                0xffff_c000_0000_0000,
                0xffff_d000_0000_2000,
                0xffff_e000_0000_0000,
                0xffff_ffff_8000_0000,
                &raw const SCRATCH as u64,
                &raw const SCRATCH as u64 + PAGE_SIZE,
                NAME.as_ptr() as u64,
                self.last_mapping,
            ]);
            let offset = self.pick([0, 0, 0, 1, 7, 8, 4088, 4095, PAGE_SIZE]);
            if self.random.below(4) == 0 {
                base.wrapping_sub(offset)
            } else {
                base.wrapping_add(offset)
            }
        }

        fn value(&mut self) -> u64 {
            match self.random.below(8) {
                0 => self.random.next(),
                1 => 1 << self.random.below(64),
                2 => (1_u64 << self.random.below(64)).wrapping_neg(),
                3 => self.random.below(256),
                4 => self.random.below(20) * PAGE_SIZE,
                5 => self.pick(self.children),
                _ => self.address(),
            }
        }

        /// Replaces arguments with some that could make the call succeed.
        fn make_plausible(&mut self, number: u64, arguments: &mut [u64; 6]) {
            const NAME: &str = "hello";
            let scratch = &raw const SCRATCH as u64 + self.random.below(PAGE_SIZE);
            let [first, second, third, fourth, ..] = arguments;
            // Low ones are most likely to be open.
            let descriptor = self.random.below(8);
            match Call::from_number(number) {
                // Mostly empty, since logging is slow.
                Some(Call::Log) => (*first, *second) = (scratch, self.pick([0, 0, 0, 0, 3, 201])),
                Some(Call::Sleep) => *first = self.random.below(1000),
                Some(Call::Map) => *first = self.random.below(8 * PAGE_SIZE),
                Some(Call::Unmap) => {
                    *first = MAP_START + self.random.below(64) * PAGE_SIZE;
                    *second = (1 + self.random.below(4)) * PAGE_SIZE;
                }
                // Few of these, since a new process takes long.
                Some(Call::Spawn) if self.random.below(8) == 0 => {
                    [*first, *second, *third] = [NAME.as_ptr() as u64, NAME.len() as u64, 0];
                }
                Some(Call::Wait) => (*first, *second) = (self.pick(self.children), scratch),
                Some(Call::Open) => {
                    [*first, *second] = self.path();
                    let any = self.random.below(64);
                    let read = OpenFlags::READ;
                    let write = read | OpenFlags::WRITE | OpenFlags::CREATE;
                    *third = self.pick([any, read.bits(), write.bits(), write.bits()]);
                }
                Some(Call::MakeDirectory | Call::Remove) => [*first, *second] = self.path(),
                Some(Call::Status) => {
                    [*first, *second] = self.path();
                    *third = scratch;
                }
                Some(Call::Rename) => {
                    [*first, *second] = self.path();
                    [*third, *fourth] = self.path();
                }
                Some(Call::Close) => *first = self.closable(),
                Some(Call::Read | Call::Write) => {
                    let call = if number == Call::Read as u64 { Call::Read } else { Call::Write };
                    [*first, *second] = [self.stream(call, descriptor), scratch];
                    *third = self.pick([0, 1, 100, PAGE_SIZE]);
                }
                Some(Call::Seek) => {
                    *first = self.pick([descriptor, self.file, self.file]);
                    *third = self.random.below(3);
                    *second = self.pick([0, 0, 1, 5000, 1 << 24, 1_u64.wrapping_neg()]);
                }
                Some(Call::StatusOfOpen) => [*first, *second] = [descriptor, scratch],
                Some(Call::ReadDirectory) => {
                    [*first, *second] = [self.pick([descriptor, self.directory]), scratch];
                }
                Some(Call::SpawnFile) if self.random.below(16) == 0 => {
                    let path = PROGRAM_FILE;
                    [*first, *second, *third] = [path.as_ptr() as u64, path.len() as u64, 0];
                }
                // Most of these ask for something that is refused before the file is read.
                Some(Call::Start) if self.random.below(4) == 0 => *first = self.start_request(),
                // Rare, so that children are left for `Wait`.
                Some(Call::WaitAny) if self.random.below(5) == 0 => {
                    [*first, *second] = [scratch, self.pick([0, 0, 1000, u64::MAX])];
                }
                Some(Call::Terminate) => *first = self.pick(self.children),
                Some(Call::Pipe) => *first = scratch,
                Some(Call::ReadLine) => {
                    [*first, *second] = [self.stream(Call::ReadLine, descriptor), scratch];
                    *third = self.random.below(100);
                }
                Some(Call::NextProcess) => {
                    let above = system::process_id() + 1000;
                    [*first, *second] = [self.pick([0, 0, self.children[0], above]), scratch];
                }
                Some(call) if call as u64 >= Call::Poll as u64 => {
                    self.make_desktop_call_plausible(call, scratch, arguments);
                }
                Some(call) => self.make_network_call_plausible(call, scratch, arguments),
                None => {}
            }
        }

        /// Writes a request into the scratch memory, half of the time one that could succeed.
        fn start_request(&mut self) -> u64 {
            const FIELDS: usize = 8;
            let can_be_bad = self.random.below(2) == 0;
            let bad_fields: [bool; FIELDS] =
                core::array::from_fn(|_| can_be_bad && self.random.below(4) == 0);
            let path = if bad_fields[0] { self.path() } else { text_range(PROGRAM_FILE) };
            let block_length = self.pick([1, 100, PAGE_SIZE, ARGUMENT_BLOCK.len() as u64]);
            let descriptor = self.random.below(8) as u32;
            let any_flags = self.random.next();
            let random_flags = self.pick([StartFlags::FOREGROUND.bits().into(), any_flags]);
            let request = RawStartRequest {
                path: path[0],
                path_length: path[1],
                arguments: if bad_fields[1] {
                    self.value()
                } else {
                    ARGUMENT_BLOCK.as_ptr() as u64
                },
                arguments_length: if bad_fields[2] { self.value() } else { block_length },
                descriptors: if bad_fields[3] {
                    [descriptor, self.random.next() as u32, descriptor]
                } else {
                    [RawStartRequest::NO_DESCRIPTOR; 3]
                },
                flags: if bad_fields[4] { random_flags as u32 } else { 0 },
                group: if bad_fields[5] {
                    self.value()
                } else {
                    self.pick([RawStartRequest::SAME_GROUP, RawStartRequest::NEW_GROUP])
                },
                session: if bad_fields[6] { self.random.below(80) } else { 0 },
                user: if bad_fields[7] { self.random.below(2) as u32 } else { SAME_USER },
                reserved: 0,
            };
            let place = &raw mut SCRATCH;
            // SAFETY: the request fits, any address is good enough for this, and only calls use the
            // memory otherwise.
            unsafe { place.cast::<RawStartRequest>().write_unaligned(request) };
            place as u64
        }

        pub fn path(&mut self) -> [u64; 2] {
            text_range(PATHS[self.random.below(PATHS.len() as u64) as usize])
        }

        fn make_call(&mut self, number: u64, arguments: [u64; 6]) {
            // SAFETY: `would_harm_this_program` has let through only what this program survives.
            let raw = unsafe { system::syscall(number, arguments) };
            let result = decode_result(raw).unwrap_or_else(|| {
                panic!("call {number:#x} with {arguments:x?} returned {raw:#x}")
            });
            let Some(call) = Call::from_number(number) else {
                assert_eq!(result, Err(Error::UnknownCall), "call {number:#x}");
                self.unknown += 1;
                return;
            };
            let index = call as usize;
            match result {
                Ok(value) => {
                    self.successes[index] += 1;
                    self.check_success(call, value, &arguments);
                }
                Err(error) => {
                    self.failures[index] += 1;
                    let is_expected = is_possible(call, error)
                        || self.user != SYSTEM_USER
                            && error == Error::NotPermitted
                            && is_refused_to_users(call);
                    assert!(is_expected, "{call:?} with {arguments:x?}: {error:?}");
                }
            }
        }

        fn check_success(&mut self, call: Call, value: u64, arguments: &[u64; 6]) {
            let [first, second, third, ..] = *arguments;
            match call {
                Call::Map => {
                    let end = value + first;
                    assert!(first > 0 && value.is_multiple_of(PAGE_SIZE));
                    assert!((MAP_START..MAP_END).contains(&value) && end <= MAP_END);
                    for address in [value, end - 1] {
                        let byte = address as *mut u8;
                        // SAFETY: the kernel has just mapped the memory for this program.
                        let old = unsafe { byte.replace(0xff) };
                        assert!(old == 0 || first == 1, "new memory at {address:#x} isn't zero");
                    }
                    self.last_mapping = value;
                }
                Call::Unmap => {
                    assert!(first >= MAP_START && first + second <= MAP_END && second > 0);
                }
                Call::Log => assert!(second <= limits::LOG_BYTES as u64),
                Call::Spawn | Call::SpawnFile | Call::Start => {
                    let place = self.random.below(KNOWN_CHILDREN as u64) as usize;
                    self.children[place] = value;
                    self.victim = (self.random.below(2) == 0).then_some(value);
                }
                Call::Wait => assert!(first != 0 && first != system::process_id()),
                Call::ProcessId => assert_ne!(value, 0),
                Call::Open => {
                    assert!(value < limits::OPEN_FILES as u64);
                    // Longer paths may name files.
                    if second <= DIRECTORY.len() as u64 {
                        self.directory = value;
                    } else {
                        self.file = value;
                    }
                }
                Call::Read | Call::Write => {
                    assert!(value <= third.min(limits::TRANSFER_BYTES as u64));
                    self.pipes.moved(first, value);
                }
                Call::Seek => assert!(value <= i64::MAX as u64),
                Call::ReadDirectory => assert!(value <= 1),
                Call::Close => {
                    assert_eq!(value, 0);
                    self.pipes.ends[first as usize] = None;
                }
                Call::Status
                | Call::StatusOfOpen
                | Call::MakeDirectory
                | Call::Remove
                | Call::Rename
                | Call::Sync => assert_eq!(value, 0),
                Call::WaitAny => assert_ne!(value, system::process_id()),
                Call::Terminate => assert!(first != 0 && first != system::process_id()),
                Call::Pipe => {
                    assert_eq!(value, 0);
                    // SAFETY: the kernel has just written there.
                    let pipe = unsafe { (first as *const RawPipe).read_unaligned() };
                    self.pipes.add(pipe);
                }
                Call::NextProcess if value == 1 => {
                    // SAFETY: as above.
                    let entry = unsafe { (second as *const RawProcessEntry).read_unaligned() };
                    assert!(entry.id > first);
                }
                Call::NextProcess => assert_eq!(value, 0),
                Call::ReadLine | Call::ReadSecret => {
                    panic!("this program has read a line that wasn't for it")
                }
                Call::Yield | Call::Sleep | Call::Clock | Call::Exit => {}
                _ => self.check_desktop_call(call, value, arguments),
            }
        }

        /// Without this the test could pass although hardly any call did something.
        fn check_variety(&self) {
            for call in Call::ALL.into_iter().filter(|call| *call != Call::Exit) {
                // Only the group that a terminal has been given to can read lines from it.
                let can_succeed = !matches!(call, Call::ReadLine | Call::ReadSecret)
                    && (self.user == SYSTEM_USER || !needs_system(call))
                    && (self.has_filesystem || !needs_filesystem(call));
                let (successes, failures) =
                    (self.successes[call as usize], self.failures[call as usize]);
                if can_succeed {
                    assert!(successes >= 5, "{call:?} succeeded only {successes} times");
                } else {
                    assert_eq!(successes, 0, "{call:?} succeeded");
                }
                let takes_input = is_possible(call, Error::InvalidArgument)
                    || is_possible(call, Error::BadDescriptor)
                    || is_possible(call, Error::BadAddress);
                assert!(!takes_input || failures >= 100, "{call:?} failed only {failures} times");
            }
            assert!(self.unknown >= 100, "only {} unknown calls", self.unknown);
        }
    }

    pub fn text_range(text: &str) -> [u64; 2] {
        [text.as_ptr() as u64, text.len() as u64]
    }

    /// The last two need the display, which only the first one gives.
    const fn needs_system(call: Call) -> bool {
        matches!(call, Call::ConfigureNetwork | Call::OpenDisplay | Call::Present | Call::ReadInput)
    }

    const fn needs_filesystem(call: Call) -> bool {
        matches!(
            call,
            Call::Open
                | Call::SetAccess
                | Call::Seek
                | Call::Status
                | Call::ReadDirectory
                | Call::MakeDirectory
                | Call::Remove
                | Call::Rename
                | Call::Sync
                | Call::SpawnFile
                | Call::Start
        )
    }
}

user::host_main!();
