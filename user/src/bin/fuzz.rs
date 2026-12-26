//! Makes random calls, most of them with values that are likely to hit a mistake.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use abi::layout::{
        IMAGE_END, IMAGE_START, MAP_END, MAP_START, PAGE_SIZE, STACK_BOTTOM, STACK_TOP, USER_END,
    };
    use abi::{Call, Error, OpenFlags, RawDirectoryEntry, RawFileStatus, decode_result, limits};
    use user::files;
    use user::random::Random;
    use user::system;
    use user::testing::Pattern;
    use usertests::fuzz::{CALLS_PER_PROCESS, EXIT_CODE};

    user::entry_point!(main);

    /// The only place where calls may write. The rest of this program relies on its memory.
    static mut SCRATCH: [u8; 2 * PAGE_SIZE as usize] = [0; 2 * PAGE_SIZE as usize];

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

    struct Fuzzer {
        random: Random,
        children: [u64; KNOWN_CHILDREN],
        last_mapping: u64,
        successes: [u32; CALL_COUNT],
        failures: [u32; CALL_COUNT],
        unknown: u32,
        has_filesystem: bool,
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
            successes: [0; CALL_COUNT],
            failures: [0; CALL_COUNT],
            unknown: 0,
            has_filesystem,
        };
        let protected = bystander.address()..bystander.address() + 2 * PAGE_SIZE;
        let mut call_count = 0;
        while call_count < CALLS_PER_PROCESS {
            let (number, arguments) = fuzzer.choose();
            if would_harm_this_program(number, &arguments, &protected) {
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
        let [first, second, ..] = arguments;
        let Some(call) = Call::from_number(number) else { return false };
        if let Some((address, length)) = written_memory(call, arguments) {
            return would_damage_this_program(address, length, protected);
        }
        match call {
            Call::Exit => true,
            Call::Sleep => *first > LONGEST_SLEEP,
            Call::Unmap => {
                let end = first.saturating_add(*second);
                *first < protected.end && end > protected.start
            }
            _ => false,
        }
    }

    /// The address and length of what a call writes to.
    fn written_memory(call: Call, arguments: &[u64; 6]) -> Option<(u64, u64)> {
        let [_, second, third, ..] = *arguments;
        match call {
            Call::Wait => Some((second, size_of::<abi::RawExitStatus>() as u64)),
            Call::Read => Some((second, third.min(limits::TRANSFER_BYTES as u64))),
            Call::Status => Some((third, size_of::<RawFileStatus>() as u64)),
            Call::StatusOfOpen => Some((second, size_of::<RawFileStatus>() as u64)),
            Call::ReadDirectory => Some((second, size_of::<RawDirectoryEntry>() as u64)),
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
                Some(Call::Spawn) if self.random.below(16) == 0 => {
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
                _ => {}
            }
        }

        fn path(&mut self) -> [u64; 2] {
            let path = PATHS[self.random.below(PATHS.len() as u64) as usize];
            [path.as_ptr() as u64, path.len() as u64]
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
                Call::Spawn | Call::SpawnFile => {
                    let place = self.random.below(KNOWN_CHILDREN as u64) as usize;
                    self.children[place] = value;
                }
                Call::Wait => assert!(first != 0 && first != system::process_id()),
                Call::ProcessId => assert_ne!(value, 0),
                Call::Open => assert!(value < limits::OPEN_FILES as u64),
                Call::Read | Call::Write => {
                    assert!(value <= third.min(limits::TRANSFER_BYTES as u64));
                }
                Call::Seek => assert!(value <= i64::MAX as u64),
                Call::ReadDirectory => assert!(value <= 1),
                Call::Close
                | Call::Status
                | Call::StatusOfOpen
                | Call::MakeDirectory
                | Call::Remove
                | Call::Rename
                | Call::Sync => assert_eq!(value, 0),
                Call::Start
                | Call::WaitAny
                | Call::Terminate
                | Call::Pipe
                | Call::ReadLine
                | Call::NextProcess => panic!("{call:?} succeeded"),
                Call::Yield | Call::Sleep | Call::Clock | Call::Exit => {}
            }
        }

        /// Without this the test could pass although hardly any call did something.
        fn check_variety(&self) {
            for call in Call::ALL.into_iter().filter(|call| *call != Call::Exit) {
                let (successes, failures) =
                    (self.successes[call as usize], self.failures[call as usize]);
                if self.has_filesystem || !needs_filesystem(call) {
                    assert!(successes >= 5, "{call:?} succeeded only {successes} times");
                } else {
                    assert_eq!(successes, 0, "{call:?} succeeded without a filesystem");
                }
                let takes_input = is_possible(call, Error::InvalidArgument)
                    || is_possible(call, Error::BadDescriptor)
                    || is_possible(call, Error::BadAddress);
                assert!(!takes_input || failures >= 100, "{call:?} failed only {failures} times");
            }
            assert!(self.unknown >= 100, "only {} unknown calls", self.unknown);
        }
    }

    const fn needs_filesystem(call: Call) -> bool {
        call as u64 >= Call::Open as u64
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
                matches!(error, Error::BadDescriptor | Error::BadAddress | Error::IsDirectory)
            }
            Call::Write => matches!(
                error,
                Error::BadDescriptor | Error::BadAddress | Error::FileTooLarge | Error::NoSpace
            ),
            Call::Seek => matches!(error, Error::BadDescriptor | Error::InvalidArgument),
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
            Call::Start
            | Call::WaitAny
            | Call::Terminate
            | Call::Pipe
            | Call::ReadLine
            | Call::NextProcess => matches!(error, Error::UnknownCall),
            Call::Exit | Call::Yield | Call::Sleep | Call::ProcessId | Call::Clock => false,
        }
    }
}

user::host_main!();
