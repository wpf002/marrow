//! Keeps data while a child commits violations, and checks that nothing else happens.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use abi::ExitStatus;
    use core::cell::Cell;
    use user::system;
    use user::testing::{Pattern, is_amd_cpu};
    use usertests::{Access, Kind, Violation, guard};

    user::entry_point!(main);

    const PAGE_COUNT: u64 = 4;
    const SEED: u64 = 0x6b65_6570;

    fn main(argument: u64) -> i32 {
        let mapped = Pattern::map(PAGE_COUNT, SEED);
        let on_stack = [const { Cell::new(SEED) }; 64];
        let provoke = |violation: Violation| {
            let child =
                system::spawn("violator", violation.to_argument()).expect("violator starts");
            // The two run side by side for a while.
            for _ in 0..3 {
                mapped.check();
                system::yield_now();
            }
            let vector = violation.fault(is_amd_cpu()).vector;
            assert_eq!(system::wait(child), Ok(ExitStatus::Killed { vector }), "{violation:?}");
            mapped.check();
            assert!(on_stack.iter().all(|word| word.get() == SEED), "{violation:?} hit the stack");
        };
        match argument {
            guard::ALL_KINDS | guard::ALL_KINDS_WITH_UMIP => {
                let has_umip = argument == guard::ALL_KINDS_WITH_UMIP;
                for &kind in Kind::ALL.iter().filter(|kind| has_umip || !kind.needs_umip()) {
                    provoke(Violation::Kind(kind));
                }
                // The child has nothing at this address, but this process does.
                for access in Access::ALL {
                    provoke(Violation::Memory(access, mapped.address()));
                }
            }
            argument => provoke(Violation::from_argument(argument).expect("a violation")),
        }
        0
    }
}

user::host_main!();
