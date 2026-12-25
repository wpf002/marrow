//! Starts processes that end at random moments, in every order that parents and children can.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use abi::Error;
    use abi::layout::PAGE_SIZE;
    use core::arch::asm;
    use core::time::Duration;
    use user::random::Random;
    use user::system;
    use usertests::storm;

    user::entry_point!(main);

    /// The rarest race needs a timer interrupt within a few instructions, so this takes many starts.
    const DURATION: Duration = Duration::from_secs(15);
    /// The levels of processes below a parent that waits.
    const GENERATIONS: u32 = 3;

    fn main(argument: u64) -> i32 {
        let (generations, seed) = storm::from_argument(argument);
        if generations == storm::WAITING_PARENT {
            start_and_wait(&mut Random::new(seed.into()));
            return 0;
        }
        let mut random = Random::new(argument);
        if generations > 1 {
            for _ in 0..random.below(4) {
                start(generations - 1, &mut random);
            }
        }
        end_somehow(&mut random)
    }

    fn start(generations: u32, random: &mut Random) -> Option<u64> {
        let argument = storm::argument(generations, random.next() as u32);
        match system::spawn("storm", argument) {
            Ok(child) => Some(child),
            Err(Error::LimitReached) => None,
            Err(error) => panic!("a start failed: {error:?}"),
        }
    }

    fn start_and_wait(random: &mut Random) {
        const CHILDREN: usize = 4;
        let end = system::clock() + DURATION;
        while system::clock() < end {
            let children: [_; CHILDREN] = core::array::from_fn(|_| start(GENERATIONS, random));
            for child in children.into_iter().flatten() {
                system::wait(child).expect("the child is there until someone waits");
                assert_eq!(system::wait(child), Err(Error::NoSuchChild));
            }
        }
    }

    fn end_somehow(random: &mut Random) -> i32 {
        const LONGEST_SLEEP_MICROSECONDS: u64 = 20_000;
        const MOST_PAGES: u64 = 200;
        /// Most ends are plain exits, because an exception logs a line, and that takes longer than
        /// a start.
        const KINDS: u64 = 40;
        match random.below(KINDS) {
            0 => {
                let microseconds = random.below(LONGEST_SLEEP_MICROSECONDS);
                system::sleep(Duration::from_micros(microseconds));
            }
            1 => {
                let byte_length = (random.below(MOST_PAGES) + 1) * PAGE_SIZE;
                system::map(byte_length).expect("the pages are within the quota");
            }
            // SAFETY: the instruction ends the process.
            2 => unsafe { asm!("ud2", options(noreturn)) },
            // SAFETY: page 0 is never mapped, so this ends the process.
            3 => unsafe { asm!("mov al, [0]", "ud2", options(noreturn)) },
            4 => system::yield_now(),
            _ => {}
        }
        random.next() as i32
    }
}

user::host_main!();
