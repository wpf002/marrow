//! Makes random calls, most of them with values that are likely to hit a mistake.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use abi::layout::{
        IMAGE_END, IMAGE_START, MAP_END, MAP_START, PAGE_SIZE, STACK_BOTTOM, STACK_TOP, USER_END,
    };
    use abi::{Call, Error, decode_result, limits};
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

    struct Fuzzer {
        random: Random,
        children: [u64; KNOWN_CHILDREN],
        last_mapping: u64,
        successes: [u32; CALL_COUNT],
        failures: [u32; CALL_COUNT],
        unknown: u32,
    }

    /// The argument is the seed.
    fn main(seed: u64) -> i32 {
        let bystander = Pattern::map(2, seed);
        let mut fuzzer = Fuzzer {
            random: Random::new(seed),
            children: [0; KNOWN_CHILDREN],
            last_mapping: 0,
            successes: [0; CALL_COUNT],
            failures: [0; CALL_COUNT],
            unknown: 0,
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
        [first, second, ..]: &[u64; 6],
        protected: &core::ops::Range<u64>,
    ) -> bool {
        const LONGEST_SLEEP: u64 = 1000;
        let scratch = &raw const SCRATCH as u64;
        let scratch = scratch..scratch + 2 * PAGE_SIZE - 8;
        match Call::from_number(number) {
            Some(Call::Exit) => true,
            Some(Call::Sleep) => *first > LONGEST_SLEEP,
            Some(Call::Unmap) => {
                let end = first.saturating_add(*second);
                *first < protected.end && end > protected.start
            }
            // The kernel would write to the image or the stack. The map window holds nothing that
            // matters but the bystander.
            Some(Call::Wait) => {
                let is_own = |range: core::ops::Range<u64>| {
                    *second < range.end && second.saturating_add(8) > range.start
                };
                !scratch.contains(second)
                    && (is_own(IMAGE_START..IMAGE_END)
                        || is_own(STACK_BOTTOM..STACK_TOP)
                        || is_own(protected.clone()))
            }
            _ => false,
        }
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
            let [first, second, third, ..] = arguments;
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
                _ => {}
            }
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
            let [first, second, ..] = *arguments;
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
                Call::Spawn => {
                    let place = self.random.below(KNOWN_CHILDREN as u64) as usize;
                    self.children[place] = value;
                }
                Call::Wait => assert!(first != 0 && first != system::process_id()),
                Call::ProcessId => assert_ne!(value, 0),
                Call::Yield | Call::Sleep | Call::Clock | Call::Exit => {}
            }
        }

        /// Without this the test could pass although hardly any call did something.
        fn check_variety(&self) {
            for call in Call::ALL.into_iter().filter(|call| *call != Call::Exit) {
                let (successes, failures) =
                    (self.successes[call as usize], self.failures[call as usize]);
                assert!(successes >= 5, "{call:?} succeeded only {successes} times");
                let takes_input = is_possible(call, Error::InvalidArgument)
                    || is_possible(call, Error::BadAddress);
                assert!(!takes_input || failures >= 100, "{call:?} failed only {failures} times");
            }
            assert!(self.unknown >= 100, "only {} unknown calls", self.unknown);
        }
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
            Call::Exit | Call::Yield | Call::Sleep | Call::ProcessId | Call::Clock => false,
        }
    }
}

user::host_main!();
