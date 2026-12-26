//! Makes random calls, most of them with values that are likely to hit a mistake.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use abi::layout::{
        IMAGE_END, IMAGE_START, MAP_END, MAP_START, PAGE_SIZE, STACK_BOTTOM, STACK_TOP, USER_END,
    };
    use abi::{
        Call, Error, OpenFlags, RawDirectoryEntry, RawFileStatus, RawNetworkConfiguration,
        RawNetworkStatus, RawPipe, RawProcessEntry, RawSocketAddresses, RawStartRequest,
        SocketAddress, StartFlags, decode_result, limits,
    };
    use user::files;
    use user::random::Random;
    use user::system;
    use user::testing::Pattern;
    use usertests::fuzz::{CALLS_PER_PROCESS, EXIT_CODE};

    user::entry_point!(main);

    /// The only place where calls may write. The rest of this program relies on its memory.
    static mut SCRATCH: [u8; 2 * PAGE_SIZE as usize] = [0; 2 * PAGE_SIZE as usize];

    static ARGUMENT_BLOCK: [u8; limits::ARGUMENT_BYTES] = [b'a'; limits::ARGUMENT_BYTES];

    const CALL_COUNT: usize = Call::ALL.len();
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

    struct Fuzzer {
        random: Random,
        children: [u64; KNOWN_CHILDREN],
        last_mapping: u64,
        /// The descriptor of the last listener at the meeting place, unless something else has it by now.
        listener: u64,
        /// The same for the last datagram socket there.
        datagram: u64,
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
        let mut fuzzer = Fuzzer {
            random: Random::new(seed),
            children: [0; KNOWN_CHILDREN],
            last_mapping: 0,
            listener: 0,
            datagram: 0,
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
            let would_wait = Call::from_number(number)
                .is_some_and(|call| fuzzer.pipes.would_wait(call, &arguments));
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

    /// In nanoseconds. A connection opens once the kernel's own thread has had its turn, after those
    /// of the other programs.
    const LONGEST_NETWORK_WAIT: u64 = 100_000_000;

    /// Where the sockets listen that other calls look for. Programs that run at the same time have
    /// different process ids, and so different addresses.
    fn meeting_place() -> u64 {
        const FIRST_PORT: u64 = 7000;
        const PORTS: u64 = 1000;
        let port = FIRST_PORT + system::process_id() % PORTS;
        SocketAddress::new([127, 0, 0, 1], port as u16).to_bits()
    }

    /// Leaves something to accept at the meeting place, even if the connection is closed by then.
    fn leave_a_connection() {
        let arguments = [meeting_place(), LONGEST_NETWORK_WAIT];
        // SAFETY: the call uses no memory.
        if let Ok(connection) = unsafe { system::call(Call::Connect, arguments) } {
            // SAFETY: as above.
            let closed = unsafe { system::call(Call::Close, [connection]) };
            assert_eq!(closed, Ok(0));
        }
    }

    /// True for calls that are allowed and would end, stop or damage the program.
    fn would_harm_this_program(
        number: u64,
        arguments: &[u64; 6],
        protected: &core::ops::Range<u64>,
    ) -> bool {
        const LONGEST_SLEEP: u64 = 1000;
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
            Call::Terminate => *first == system::process_id(),
            Call::Sleep => *first > LONGEST_SLEEP,
            Call::Connect | Call::SetTimeout => *second > LONGEST_NETWORK_WAIT,
            Call::Resolve => *fourth > LONGEST_NETWORK_WAIT,
            Call::ReceiveFrom => {
                let length = (*third).min(limits::TRANSFER_BYTES as u64);
                would_damage_this_program(*second, length, protected)
            }
            Call::Unmap => {
                let end = first.saturating_add(*second);
                *first < protected.end && end > protected.start
            }
            _ => false,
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
            _ => None,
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
        fn pick<const COUNT: usize>(&mut self, values: [u64; COUNT]) -> u64 {
            values[self.random.below(COUNT as u64) as usize]
        }

        fn choose(&mut self) -> (u64, [u64; 6]) {
            if let Some(child) = self.victim.take() {
                return (Call::Terminate as u64, [child, 0, 0, 0, 0, 0]);
            }
            let number = match self.random.below(16) {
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
            let index = self.random.below(3) as usize;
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
                Some(Call::Close) => *first = descriptor,
                Some(Call::Read | Call::Write) => {
                    [*first, *second] = [descriptor, scratch];
                    *third = self.pick([0, 1, 100, PAGE_SIZE]);
                }
                Some(Call::Seek) => {
                    [*first, *third] = [descriptor, self.random.below(3)];
                    *second = self.pick([0, 0, 1, 5000, 1 << 24, 1_u64.wrapping_neg()]);
                }
                Some(Call::StatusOfOpen | Call::ReadDirectory) => {
                    [*first, *second] = [descriptor, scratch];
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
                    [*first, *second, *third] = [descriptor, scratch, self.random.below(100)];
                }
                Some(Call::NextProcess) => {
                    let above = system::process_id() + 1000;
                    [*first, *second] = [self.pick([0, 0, self.children[0], above]), scratch];
                }
                Some(Call::Connect) => {
                    [*first, *second] = [meeting_place(), self.pick([0, LONGEST_NETWORK_WAIT])];
                }
                Some(Call::Listen) => {
                    *first = self.pick([0, meeting_place(), meeting_place()]);
                    *second = self.random.below(20);
                }
                Some(Call::Accept | Call::SocketAddresses) => {
                    [*first, *second] = [self.pick([descriptor, self.listener]), scratch];
                }
                Some(Call::OpenDatagram) => {
                    let port = self.pick([0, meeting_place()]);
                    [*first, *second] = [1 + self.random.below(2), port];
                }
                Some(Call::SendTo | Call::ReceiveFrom) => {
                    [*first, *second] = [self.pick([descriptor, self.datagram]), scratch];
                    *third = self.pick([0, 1, 1472, 1473]);
                    let is_sending = number == Call::SendTo as u64;
                    *fourth = if is_sending { meeting_place() } else { scratch };
                }
                Some(Call::ShutDown) => *first = descriptor,
                Some(Call::SetTimeout) => [*first, *second] = [descriptor, 0],
                Some(Call::Resolve) => {
                    [*first, *second] = text_range(["localhost", "10.1.2.3", "a..b"][index]);
                    [*third, *fourth] = [scratch, 0];
                }
                Some(Call::NetworkStatus) => *first = scratch,
                Some(Call::ConfigureNetwork) => {
                    let mode = self.random.below(4) as u32;
                    let configuration = RawNetworkConfiguration { mode, ..Default::default() };
                    let place = &raw mut SCRATCH;
                    // SAFETY: as in `start_request`.
                    unsafe {
                        place.cast::<RawNetworkConfiguration>().write_unaligned(configuration);
                    }
                    *first = place as u64;
                }
                _ => {}
            }
        }

        /// Writes a request into the scratch memory, half of the time one that could succeed.
        fn start_request(&mut self) -> u64 {
            const FIELDS: usize = 6;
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
            };
            let place = &raw mut SCRATCH;
            // SAFETY: the request fits, any address is good enough for this, and only calls use the
            // memory otherwise.
            unsafe { place.cast::<RawStartRequest>().write_unaligned(request) };
            place as u64
        }

        fn path(&mut self) -> [u64; 2] {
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
                    assert!(is_possible(call, error), "{call:?} with {arguments:x?}: {error:?}");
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
                Call::Open => assert!(value < limits::OPEN_FILES as u64),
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
                Call::Connect | Call::Listen | Call::Accept | Call::OpenDatagram => {
                    // Otherwise a later call could wait without end.
                    // SAFETY: the call uses no memory.
                    let limited = unsafe { system::call(Call::SetTimeout, [value, 0]) };
                    assert_eq!(limited, Ok(0));
                    if call == Call::Listen && first == meeting_place() {
                        self.listener = value;
                        leave_a_connection();
                    }
                    if call == Call::OpenDatagram && second == meeting_place() {
                        self.datagram = value;
                        let arguments = [value, 0, 0, meeting_place()];
                        // SAFETY: an empty datagram uses no memory. It fails for a socket for echo
                        // requests, which must have eight bytes.
                        let _ = unsafe { system::call(Call::SendTo, arguments) };
                    }
                }
                Call::SendTo => assert_eq!(value, third),
                Call::ReceiveFrom => assert!(value <= third),
                Call::ShutDown
                | Call::SetTimeout
                | Call::SocketAddresses
                | Call::NetworkStatus
                | Call::ConfigureNetwork => assert_eq!(value, 0),
                Call::Resolve => assert_eq!(value, 1),
                Call::NextProcess if value == 1 => {
                    // SAFETY: as above.
                    let entry = unsafe { (second as *const RawProcessEntry).read_unaligned() };
                    assert!(entry.id > first);
                }
                Call::NextProcess => assert_eq!(value, 0),
                // It needs the terminal, which a program that calls at random would wait for.
                Call::ReadLine => panic!("a pipe or a file passed for a terminal"),
                Call::Yield | Call::Sleep | Call::Clock | Call::Exit => {}
            }
        }

        /// Without this the test could pass although hardly any call did something.
        fn check_variety(&self) {
            for call in Call::ALL.into_iter().filter(|call| *call != Call::Exit) {
                let can_succeed =
                    call != Call::ReadLine && (self.has_filesystem || !needs_filesystem(call));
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

    fn text_range(text: &str) -> [u64; 2] {
        [text.as_ptr() as u64, text.len() as u64]
    }

    const fn needs_filesystem(call: Call) -> bool {
        matches!(
            call,
            Call::Open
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

    /// Errors of every call with a path.
    const fn is_possible_for_path(error: Error) -> bool {
        matches!(
            error,
            Error::BadAddress
                | Error::TooLong
                | Error::BadPath
                | Error::NotFound
                | Error::NotDirectory
                | Error::NoFilesystem
        )
    }

    /// Errors of a peer.
    const fn is_possible_for_socket(error: Error) -> bool {
        matches!(
            error,
            Error::ConnectionRefused
                | Error::ConnectionReset
                | Error::TimedOut
                | Error::Unreachable
        )
    }

    const fn is_possible(call: Call, error: Error) -> bool {
        match call {
            Call::Log => matches!(error, Error::BadAddress | Error::TooLong),
            Call::Map => {
                matches!(error, Error::InvalidArgument | Error::LimitReached | Error::OutOfMemory)
            }
            Call::Unmap => matches!(error, Error::InvalidArgument),
            Call::Spawn => matches!(
                error,
                Error::BadAddress
                    | Error::TooLong
                    | Error::NoSuchProgram
                    | Error::LimitReached
                    | Error::OutOfMemory
            ),
            Call::Wait => matches!(error, Error::BadAddress | Error::NoSuchChild),
            Call::Open => {
                is_possible_for_path(error)
                    || matches!(
                        error,
                        Error::InvalidArgument
                            | Error::LimitReached
                            | Error::AlreadyExists
                            | Error::IsDirectory
                            | Error::NoSpace
                    )
            }
            Call::Close => matches!(error, Error::BadDescriptor),
            Call::Read => {
                is_possible_for_socket(error)
                    || matches!(
                        error,
                        Error::BadDescriptor | Error::BadAddress | Error::IsDirectory
                    )
            }
            Call::Write => {
                is_possible_for_socket(error)
                    || matches!(
                        error,
                        Error::BadDescriptor
                            | Error::BadAddress
                            | Error::BrokenPipe
                            | Error::FileTooLarge
                            | Error::NoSpace
                    )
            }
            Call::Seek => {
                matches!(error, Error::BadDescriptor | Error::InvalidArgument | Error::NotSeekable)
            }
            Call::Status => is_possible_for_path(error),
            Call::StatusOfOpen => matches!(error, Error::BadDescriptor | Error::BadAddress),
            Call::ReadDirectory => {
                matches!(error, Error::BadDescriptor | Error::BadAddress | Error::NotDirectory)
            }
            Call::MakeDirectory => {
                is_possible_for_path(error)
                    || matches!(error, Error::AlreadyExists | Error::NoSpace)
            }
            Call::Remove => {
                is_possible_for_path(error)
                    || matches!(error, Error::Busy | Error::DirectoryNotEmpty)
            }
            Call::Rename => {
                is_possible_for_path(error)
                    || matches!(
                        error,
                        Error::Busy
                            | Error::AlreadyExists
                            | Error::InvalidArgument
                            | Error::NoSpace
                    )
            }
            Call::Sync => matches!(error, Error::NoFilesystem),
            Call::SpawnFile => {
                is_possible_for_path(error)
                    || matches!(
                        error,
                        Error::IsDirectory
                            | Error::BadExecutable
                            | Error::LimitReached
                            | Error::OutOfMemory
                    )
            }
            Call::Start => {
                is_possible(Call::SpawnFile, error)
                    || matches!(
                        error,
                        Error::InvalidArgument
                            | Error::BadDescriptor
                            | Error::NotTerminal
                            | Error::NotPermitted
                    )
            }
            Call::WaitAny => matches!(error, Error::BadAddress | Error::NoSuchChild),
            Call::Terminate => matches!(error, Error::NoSuchProcess | Error::NotPermitted),
            Call::Pipe => {
                matches!(error, Error::BadAddress | Error::LimitReached | Error::OutOfMemory)
            }
            Call::ReadLine => matches!(error, Error::BadDescriptor | Error::NotTerminal),
            Call::NextProcess | Call::NetworkStatus => matches!(error, Error::BadAddress),
            Call::Connect => {
                is_possible_for_socket(error)
                    || matches!(
                        error,
                        Error::InvalidArgument | Error::LimitReached | Error::NoNetwork
                    )
            }
            Call::Listen | Call::OpenDatagram => matches!(
                error,
                Error::InvalidArgument
                    | Error::LimitReached
                    | Error::AddressInUse
                    | Error::NoNetwork
            ),
            Call::Accept => matches!(
                error,
                Error::BadDescriptor | Error::BadAddress | Error::LimitReached | Error::TimedOut
            ),
            Call::SendTo | Call::ReceiveFrom => {
                is_possible_for_socket(error)
                    || matches!(
                        error,
                        Error::BadDescriptor
                            | Error::BadAddress
                            | Error::InvalidArgument
                            | Error::TooLong
                            | Error::NoNetwork
                    )
            }
            Call::ShutDown => {
                is_possible_for_socket(error)
                    || matches!(error, Error::BadDescriptor | Error::BrokenPipe)
            }
            Call::SetTimeout => matches!(error, Error::BadDescriptor),
            Call::SocketAddresses => matches!(error, Error::BadDescriptor | Error::BadAddress),
            Call::Resolve => matches!(
                error,
                Error::BadAddress
                    | Error::TooLong
                    | Error::InvalidArgument
                    | Error::LimitReached
                    | Error::NoNetwork
                    | Error::TimedOut
            ),
            Call::ConfigureNetwork => matches!(error, Error::BadAddress | Error::InvalidArgument),
            Call::Exit | Call::Yield | Call::Sleep | Call::ProcessId | Call::Clock => false,
        }
    }
}

user::host_main!();
