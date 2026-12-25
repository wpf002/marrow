//! Ends with open files, by itself and by exceptions, while its parent hasn't waited yet.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use abi::limits::OPEN_FILES;
    use abi::{Call, Error, ExitStatus, OpenFlags, decode_result};
    use core::arch::asm;
    use core::mem::forget;
    use core::time::Duration;
    use user::files::{File, remove, rename, status};
    use user::system::{self, clock, sleep, spawn, wait};
    use user::text::Line;
    use usertests::files::holder::{CHILDREN, EXIT, FAULT, PARENT, ROUNDS, STRANGER};

    user::entry_point!(main);

    const EXIT_CODE: i32 = 5;
    const NAP: Duration = Duration::from_millis(5);

    fn main(argument: u64) -> i32 {
        let number = argument as u32;
        match argument - u64::from(number) {
            PARENT => run_parent(),
            STRANGER => check_descriptors(number.into()),
            kind @ (EXIT | FAULT) => {
                hold(number);
                if kind == FAULT {
                    // SAFETY: page 0 is never mapped, so this ends the process.
                    unsafe { asm!("mov {}, [0]", out(reg) _, options(readonly, nostack)) };
                }
                return EXIT_CODE;
            }
            _ => panic!("unknown argument {argument:#x}"),
        }
        0
    }

    fn text(line: &Line) -> &str {
        str::from_utf8(line.as_bytes()).expect("formatted text is UTF-8")
    }

    /// Uses every descriptor, and ends only once the parent allows it.
    fn hold(number: u32) {
        let held = Line::format(format_args!("/held-{number}"));
        let allowed = Line::format(format_args!("/allowed-{number}"));
        let flags = OpenFlags::READ | OpenFlags::WRITE | OpenFlags::CREATE;
        for index in 0..OPEN_FILES as u64 {
            let file = File::open(text(&held), flags).expect("there is a free descriptor");
            assert_eq!(file.descriptor(), index);
            forget(file);
        }
        while status(text(&allowed)) == Err(Error::NotFound) {
            sleep(NAP);
        }
    }

    /// Asks again as long as the kernel gives this error.
    fn retry<Value>(
        error: Error,
        mut action: impl FnMut() -> Result<Value, Error>,
    ) -> Result<Value, Error> {
        const TIME_LIMIT: Duration = Duration::from_secs(60);
        let end = clock() + TIME_LIMIT;
        loop {
            let result = action();
            if !matches!(&result, Err(found) if *found == error) || clock() > end {
                return result;
            }
            sleep(NAP);
        }
    }

    fn run_parent() {
        check_stranger();
        for round in 0..ROUNDS {
            let children: [u64; CHILDREN as usize] = core::array::from_fn(|index| {
                let kind = if index % 2 == 0 { EXIT } else { FAULT };
                spawn("holder", kind | index as u64).expect("there are few children")
            });
            for index in 0..CHILDREN {
                let held = Line::format(format_args!("/held-{index}"));
                let held = text(&held);
                retry(Error::NotFound, || status(held)).expect("the child makes the file");
                assert_eq!(remove(held), Err(Error::Busy), "round {round}");
            }
            for index in 0..CHILDREN {
                let line = Line::format(format_args!("/allowed-{index}"));
                let allowed = text(&line);
                assert_eq!(rename(allowed, "/x"), Err(Error::NotFound));
                drop(File::create(allowed).expect("the name is free"));
                let held = Line::format(format_args!("/held-{index}"));
                let removed = retry(Error::Busy, || remove(text(&held)));
                assert_eq!(removed, Ok(()), "a child that has ended has nothing open");
                assert_eq!(remove(allowed), Ok(()));
            }
            for (index, child) in children.into_iter().enumerate() {
                let expected = if index % 2 == 0 {
                    ExitStatus::Exited(EXIT_CODE)
                } else {
                    ExitStatus::Killed { vector: 14 }
                };
                assert_eq!(wait(child), Ok(expected));
            }
        }
    }

    fn check_stranger() {
        let files: [File; 3] =
            core::array::from_fn(|_| File::open("/", OpenFlags::READ).expect("the root is there"));
        let child = spawn("holder", STRANGER | files.len() as u64).expect("there are no others");
        assert_eq!(wait(child), Ok(ExitStatus::Exited(0)));
        assert!(files.iter().all(|file| file.status().is_ok()), "the child can't close them");
    }

    fn check_descriptors(count: u64) {
        for descriptor in 0..count {
            for call in [Call::Close, Call::Read, Call::Write, Call::Seek, Call::ReadDirectory] {
                // SAFETY: with a length of 0 the first two use no memory. The others get no address
                // that the kernel could write to.
                let raw = unsafe { system::syscall(call as u64, [descriptor, 0, 0, 0, 0, 0]) };
                assert_eq!(decode_result(raw), Some(Err(Error::BadDescriptor)), "{call:?}");
            }
        }
        let own = File::open("/", OpenFlags::READ).expect("the root is there");
        assert_eq!(own.descriptor(), 0);
    }
}

user::host_main!();
