//! Enters the kernel in unusual states and compares all registers before and after.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use abi::layout::{IMAGE_START, PAGE_SIZE, STACK_BOTTOM};
    use abi::{Call, Error, ExitStatus, RawExitStatus, decode_result};
    use core::arch::naked_asm;
    use core::cell::Cell;
    use core::time::Duration;
    use user::cpu_state::{CpuState, DEFAULT_FLAGS, Event, R11, RAX, RCX, SPIN_FLAGS, observe};
    use user::random::Random;
    use user::system;
    use usertests::{entry, exiter};

    user::entry_point!(main);

    const RDX: usize = 3;
    const RSI: usize = 4;
    const RDI: usize = 5;

    const ARITHMETIC: u64 = 0x8d5;
    const DIRECTION: u64 = 1 << 10;
    const NESTED_TASK: u64 = 1 << 14;
    const ALIGNMENT_CHECK: u64 = 1 << 18;
    const IDENTIFICATION: u64 = 1 << 21;
    const FLAGS: [u64; 7] = [
        0,
        ARITHMETIC,
        DIRECTION,
        NESTED_TASK,
        ALIGNMENT_CHECK,
        IDENTIFICATION,
        ARITHMETIC | DIRECTION | NESTED_TASK | ALIGNMENT_CHECK | IDENTIFICATION,
    ];

    const FIRST_NON_CANONICAL: u64 = 1 << 47;
    /// None of these is the top of a usable stack.
    const STACK_POINTERS: [u64; 7] = [
        0,
        3,
        STACK_BOTTOM,
        IMAGE_START + 0x18,
        FIRST_NON_CANONICAL,
        0xffff_8000_0010_0000,
        u64::MAX,
    ];

    const TEXT: &str = "a call from an unusual state";
    const CHILD: &str = "exiter";
    const CHILD_CODE: i32 = 21;

    fn main(argument: u64) -> i32 {
        match argument {
            entry::CHECK_CALLS => check_calls(),
            entry::SINGLE_STEP => call_with_trap_flag(),
            _ => panic!("unknown argument {argument}"),
        }
        0
    }

    fn check_calls() {
        let mut random = Random::new(1);
        for flags in FLAGS {
            for stack_pointer in STACK_POINTERS {
                for event in [Event::Call, Event::CallAtPageEnd] {
                    let mut call = |number, arguments| {
                        let mut before = CpuState::random(&mut random);
                        before.flags = DEFAULT_FLAGS | flags;
                        before.stack_pointer = stack_pointer;
                        call(before, event, number, arguments)
                    };
                    make_every_call(&mut call);
                    make_unknown_calls(&mut call);
                }
            }
            spin_without_stack(flags, &mut random);
        }
    }

    fn call(mut before: CpuState, event: Event, number: u64, arguments: [u64; 3]) -> u64 {
        before.general[RAX] = number;
        let [first, second, third] = arguments;
        [before.general[RDI], before.general[RSI], before.general[RDX]] = [first, second, third];
        // SAFETY: `make_every_call` passes pointers to memory that may change.
        let after = unsafe { observe(&before, event) };
        before.check_same(&after, &[RAX, RCX, R11], 0);
        for (name, value) in [("rcx", after.general[RCX]), ("r11", after.general[R11])] {
            assert!(
                value < FIRST_NON_CANONICAL,
                "{name} is {value:#x}, which belongs to the kernel"
            );
        }
        after.general[RAX]
    }

    /// Every call but `Exit`, with arguments that let it succeed.
    fn make_every_call(call: &mut impl FnMut(u64, [u64; 3]) -> u64) {
        let mut succeed = |kind: Call, arguments| match decode_result(call(kind as u64, arguments))
        {
            Some(Ok(value)) => value,
            failure => panic!("{kind:?} returned {failure:?}"),
        };
        succeed(Call::Log, [TEXT.as_ptr() as u64, 1, 0]);
        succeed(Call::Yield, [0; 3]);
        succeed(Call::Sleep, [1, 0, 0]);
        assert_eq!(succeed(Call::ProcessId, [0; 3]), system::process_id());
        let earlier = system::clock();
        let now = Duration::from_nanos(succeed(Call::Clock, [0; 3]));
        assert!(earlier <= now && now <= system::clock());

        let page = succeed(Call::Map, [PAGE_SIZE, 0, 0]);
        // SAFETY: the page is new and mapped.
        assert_eq!(unsafe { (page as *const u64).read_volatile() }, 0);
        succeed(Call::Unmap, [page, PAGE_SIZE, 0]);

        let name = [CHILD.as_ptr() as u64, CHILD.len() as u64];
        let child = succeed(Call::Spawn, [name[0], name[1], exiter::argument(0, CHILD_CODE)]);
        let status = Cell::new(RawExitStatus::default());
        succeed(Call::Wait, [child, status.as_ptr() as u64, 0]);
        assert_eq!(status.get().try_into(), Ok(ExitStatus::Exited(CHILD_CODE)));
    }

    /// The kernel must look at all of `rax`.
    fn make_unknown_calls(call: &mut impl FnMut(u64, [u64; 3]) -> u64) {
        let highest = Call::ALL.len() as u64 - 1;
        let garbage = [1 << 32, 1 << 63, 0xffff_ffff_0000_0000];
        let known_low_halves =
            garbage.into_iter().map(|upper_half| upper_half | Call::ProcessId as u64);
        for number in [highest + 1, 0x100, u64::MAX].into_iter().chain(known_low_halves) {
            let result = decode_result(call(number, [0; 3]));
            assert_eq!(result, Some(Err(Error::UnknownCall)), "call {number:#x}");
        }
    }

    /// Interrupts must find a stack of their own, whatever `rsp` holds, and return with it.
    fn spin_without_stack(flags: u64, random: &mut Random) {
        /// Several time slices.
        const SHORTEST: Duration = Duration::from_millis(30);
        for stack_pointer in STACK_POINTERS {
            let mut rounds = 1 << 20;
            loop {
                let mut before = CpuState::random(random);
                before.flags = DEFAULT_FLAGS | flags;
                before.stack_pointer = stack_pointer;
                let start = system::clock();
                // SAFETY: the loop uses no memory but its counter.
                let after = unsafe { observe(&before, Event::Spin(rounds)) };
                before.check_same(&after, &[], SPIN_FLAGS);
                if system::clock() - start >= SHORTEST {
                    break;
                }
                rounds *= 2;
            }
        }
    }

    /// The kernel runs without the trap flag and gives it back, so the first instruction after the
    /// call is the one that the CPU stops at.
    #[unsafe(naked)]
    unsafe extern "sysv64" fn step_over_call(_flags: u64, _unused: u64, _call: u64) {
        naked_asm!("mov eax, edx", "push rdi", "popfq", "syscall", "nop", "ud2")
    }

    fn call_with_trap_flag() {
        const TRAP: u64 = 1 << 8;
        /// The end of `nop`.
        const STOP: u64 = 7;
        let rip = step_over_call as *const () as u64 + STOP;
        user::log!("exception 1 (debug), error code 0x0, rip {rip:#018x}");
        // SAFETY: the routine ends the process and changes no memory but the stack.
        unsafe { step_over_call(DEFAULT_FLAGS | TRAP, 0, Call::ProcessId as u64) };
    }
}

user::host_main!();
