//! Keeps values of its own in every register, while it is preempted and while it makes calls.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use abi::Call;
    use core::time::Duration;
    use user::cpu_state::{CpuState, Event, R11, RAX, RCX, SPIN_FLAGS, observe};
    use user::random::Random;
    use user::system;
    use usertests::registers;

    user::entry_point!(main);

    const SHORTEST: Duration = Duration::from_millis(1500);
    /// A busy host can take this long to give every program its interruptions.
    const LONGEST: Duration = Duration::from_secs(60);
    /// The loop is made longer until it takes this long, which is part of a time slice. The other
    /// programs run the same loop, so three of them take longer than [`INTERRUPTED`].
    const SHORTEST_SPIN: Duration = Duration::from_millis(5);
    const FIRST_SPIN_ROUNDS: u64 = 1_000_000;
    /// Longer than a time slice, so others have run in between.
    const INTERRUPTED: Duration = Duration::from_millis(15);
    const FEWEST_INTERRUPTIONS: u32 = 5;

    /// The argument is the seed of the values.
    fn main(seed: u64) -> i32 {
        let mut random = Random::new(seed);
        let needed_interruptions =
            if seed & registers::ALONE != 0 { 0 } else { FEWEST_INTERRUPTIONS };
        let first = system::clock();
        let mut interruptions = 0;
        let mut spin_rounds = FIRST_SPIN_ROUNDS;
        loop {
            let elapsed = system::clock() - first;
            if elapsed >= SHORTEST && interruptions >= needed_interruptions {
                return 0;
            }
            assert!(elapsed < LONGEST, "only {interruptions} interruptions");
            let before = CpuState::random(&mut random);
            let start = system::clock();
            // SAFETY: the loop uses no memory but its counter.
            let after = unsafe { observe(&before, Event::Spin(spin_rounds)) };
            let duration = system::clock() - start;
            if duration >= INTERRUPTED {
                interruptions += 1;
            } else if duration < SHORTEST_SPIN {
                spin_rounds *= 2;
            }
            before.check_same(&after, &[], SPIN_FLAGS);

            for call in [Call::Yield, Call::ProcessId] {
                let mut before = CpuState::random(&mut random);
                before.general[RAX] = call as u64;
                // SAFETY: neither call uses memory.
                let after = unsafe { observe(&before, Event::Call) };
                before.check_same(&after, &[RAX, RCX, R11], 0);
            }
        }
    }
}

user::host_main!();
