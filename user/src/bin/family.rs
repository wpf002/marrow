//! Starts programs, waits for them or leaves them behind.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use abi::{Error, ExitStatus};
    use core::arch::asm;
    use core::time::Duration;
    use user::system::{self, process_id, spawn, wait};
    use usertests::{Kind, Violation, exiter, family};

    user::entry_point!(main);

    /// Longer than this program runs after it has started its children.
    const CHILD_MILLISECONDS: u32 = 60;

    fn main(argument: u64) -> i32 {
        match argument {
            family::CHECK_CALLS => check_calls(),
            family::LEAVE_RUNNING_CHILDREN => start_children(CHILD_MILLISECONDS),
            family::LEAVE_ENDED_CHILDREN => {
                start_children(0);
                system::sleep(Duration::from_millis(CHILD_MILLISECONDS.into()));
            }
            family::DIE_WITH_CHILDREN => {
                start_children(CHILD_MILLISECONDS);
                die();
            }
            family::LEAVE_GRANDCHILDREN => {
                spawn("family", family::LEAVE_RUNNING_CHILDREN).expect("family starts");
            }
            stranger if stranger & family::STRANGER != 0 => {
                let id = stranger & !family::STRANGER;
                assert_eq!(wait(id), Err(Error::NoSuchChild), "waiting for the stranger {id}");
            }
            // Also what is left of the first argument if it doesn't arrive whole.
            _ => panic!("unknown argument {argument:#x}"),
        }
        process_id() as i32
    }

    fn start_children(milliseconds: u32) {
        for _ in 0..family::CHILD_COUNT {
            spawn("exiter", exiter::argument(milliseconds, 1)).expect("exiter starts");
        }
    }

    fn die() -> ! {
        // SAFETY: the first block only takes an address, and the second ends the process.
        unsafe {
            let rip: u64;
            asm!("lea {}, [rip + 2f]", "jmp 3f", "2: ud2", "3:", out(reg) rip,
            options(nomem, nostack, preserves_flags));
            user::log!("exception 6 (invalid opcode), error code 0x0, rip {rip:#018x}");
            asm!("jmp {}", in(reg) rip, options(noreturn));
        }
    }

    fn check_calls() {
        let me = process_id();
        assert_ne!(me, 0);
        assert_eq!(process_id(), me);

        let codes = [5, -5, i32::MIN];
        let children = codes.map(|code| {
            spawn("exiter", exiter::argument(CHILD_MILLISECONDS, code)).expect("exiter starts")
        });
        let [first, second, third] = children;
        assert!(first != second && second != third && third != first && !children.contains(&me));

        // The second child is one of this program's, not of its sibling's.
        let stranger = spawn("family", family::STRANGER | second).expect("family starts");
        assert_eq!(wait(stranger), Ok(ExitStatus::Exited(stranger as i32)));
        let relative = spawn("family", family::STRANGER | me).expect("family starts");
        assert_eq!(wait(relative), Ok(ExitStatus::Exited(relative as i32)));

        // In another order than they started, and each once.
        for index in [2, 0, 1] {
            assert_eq!(wait(children[index]), Ok(ExitStatus::Exited(codes[index])));
        }
        for id in children.into_iter().chain([stranger, relative, me, 0, relative + 1, u64::MAX]) {
            assert_eq!(wait(id), Err(Error::NoSuchChild), "waiting for {id}");
        }
        check_wait_times();

        let violation = Violation::Kind(Kind::UndefinedInstruction);
        let violator = spawn("violator", violation.to_argument()).expect("violator starts");
        assert_eq!(wait(violator), Ok(ExitStatus::Killed { vector: 6 }));
    }

    /// Waiting lasts until a running child has ended. One that ended earlier is still there.
    fn check_wait_times() {
        const DURATION: Duration = Duration::from_millis(CHILD_MILLISECONDS as u64);
        let start = system::clock();
        let child =
            spawn("exiter", exiter::argument(CHILD_MILLISECONDS, 6)).expect("exiter starts");
        assert_eq!(wait(child), Ok(ExitStatus::Exited(6)));
        assert!(system::clock() - start >= DURATION, "the wait was too short");

        let child = spawn("exiter", exiter::argument(0, 7)).expect("exiter starts");
        system::sleep(DURATION);
        assert_eq!(wait(child), Ok(ExitStatus::Exited(7)));
    }
}

user::host_main!();
