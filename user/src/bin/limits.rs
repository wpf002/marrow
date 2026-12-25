//! Uses as much as a process can have, and then more.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use abi::layout::{IMAGE_START, MAP_END, MAP_START, PAGE_SIZE, STACK_BOTTOM, STACK_SIZE};
    use abi::{Call, Error, ExitStatus, decode_result, limits as abi_limits};
    use core::arch::asm;
    use core::time::Duration;
    use user::system::{self, map, spawn, wait};
    use user::testing::Pattern;
    use usertests::{exiter, limits};

    user::entry_point!(main);

    const QUOTA: u64 = abi_limits::MAPPED_PAGES;
    const FILLER: u8 = 0xee;

    fn main(argument: u64) -> i32 {
        match argument {
            limits::MEMORY => {
                check_sizes();
                check_quota();
                check_unmap();
                check_window();
            }
            limits::CHILDREN => check_children(),
            limits::LEAVE_MEMORY => {
                let pages = map(QUOTA * PAGE_SIZE).expect("the quota is unused");
                assert_zero(pages, QUOTA * PAGE_SIZE);
                fill(pages, QUOTA * PAGE_SIZE);
            }
            limits::FAULT_WITH_MEMORY => {
                map(QUOTA * PAGE_SIZE).expect("the quota is unused");
                // SAFETY: page 0 is never mapped, so this ends the process.
                unsafe { asm!("mov {}, [0]", out(reg) _, options(readonly, nostack)) };
            }
            limits::FILL_PROCESS_TABLE => fill_process_table(),
            limits::SCARCE_MEMORY => run_out_of_memory(),
            limits::FILLER => {
                let error = start_endless_children();
                assert_eq!(error, Error::LimitReached);
            }
            _ => panic!("unknown argument {argument}"),
        }
        0
    }

    /// Unmaps by number, so that wrong addresses can be tried as well.
    fn unmap(address: u64, byte_length: u64) -> Result<u64, Error> {
        // SAFETY: the callers name memory that nothing uses, or that the kernel must refuse to take.
        let result =
            unsafe { system::syscall(Call::Unmap as u64, [address, byte_length, 0, 0, 0, 0]) };
        decode_result(result).expect("a known error")
    }

    /// Whether the kernel accepts the page as a buffer.
    fn kernel_can_read(address: u64) -> bool {
        let name = [address, 16, 0, 0, 0, 0];
        // SAFETY: the kernel only reads the name, which no program has.
        match decode_result(unsafe { system::syscall(Call::Spawn as u64, name) }) {
            Some(Err(Error::NoSuchProgram)) => true,
            Some(Err(Error::BadAddress)) => false,
            result => panic!("the kernel took {address:#x} for a name: {result:?}"),
        }
    }

    fn fill(start: *mut u8, byte_length: u64) {
        // SAFETY: the callers pass memory that they have mapped.
        unsafe { start.write_bytes(FILLER, byte_length as usize) };
    }

    fn assert_zero(start: *mut u8, byte_length: u64) {
        let word_count = byte_length as usize / size_of::<u64>();
        // SAFETY: the callers pass whole mapped pages.
        let words = unsafe { core::slice::from_raw_parts(start.cast::<u64>(), word_count) };
        let dirty = words.iter().position(|&word| word != 0);
        assert_eq!(dirty, None, "new memory at {start:p} isn't zero");
    }

    fn check_sizes() {
        let last_page = PAGE_SIZE.wrapping_neg();
        for byte_length in [0, last_page + 1, u64::MAX - 1, u64::MAX] {
            assert_eq!(map(byte_length), Err(Error::InvalidArgument), "{byte_length:#x} bytes");
        }
        for byte_length in [QUOTA * PAGE_SIZE + 1, MAP_END - MAP_START, 1 << 47, 1 << 63, last_page]
        {
            assert_eq!(map(byte_length), Err(Error::LimitReached), "{byte_length:#x} bytes");
        }
    }

    /// Memory comes back zeroed, however often, and the failures above have cost nothing.
    fn check_quota() {
        for _ in 0..2 {
            let pages = map(QUOTA * PAGE_SIZE).expect("the whole quota is free");
            assert!(pages as u64 >= MAP_START && pages as u64 + QUOTA * PAGE_SIZE <= MAP_END);
            assert_zero(pages, QUOTA * PAGE_SIZE);
            fill(pages, QUOTA * PAGE_SIZE);
            assert_eq!(map(1), Err(Error::LimitReached));
            let middle = pages as u64 + QUOTA / 2 * PAGE_SIZE;
            assert_eq!(unmap(middle, PAGE_SIZE), Ok(0));
            assert_eq!(map(PAGE_SIZE + 1), Err(Error::LimitReached), "one page is free, not two");
            let page = map(1).expect("one page is free again");
            assert_zero(page, PAGE_SIZE);
            assert_eq!(map(1), Err(Error::LimitReached));
            assert_eq!(unmap(page as u64, PAGE_SIZE), Ok(0));
            // SAFETY: the page before the one taken back is still mapped.
            assert_eq!(unsafe { ((middle - 1) as *const u8).read_volatile() }, FILLER);
            assert_eq!(unmap(pages as u64, QUOTA / 2 * PAGE_SIZE), Ok(0));
            assert_eq!(unmap(middle + PAGE_SIZE, (QUOTA / 2 - 1) * PAGE_SIZE), Ok(0));
        }
    }

    /// A refused call must leave every page as it is.
    fn check_unmap() {
        const PAGES: u64 = 6;
        let before = Pattern::map(PAGES, 1);
        let start = before.address();
        let page = |index: u64| start + index * PAGE_SIZE;
        let neighbour = Pattern::map(1, 2);
        assert_eq!(neighbour.address(), page(PAGES), "the test needs neighbouring mappings");
        let refused = [
            (start, 0),
            (start + 1, PAGE_SIZE),
            (start, PAGE_SIZE - 1),
            (start, PAGE_SIZE + 8),
            (start - PAGE_SIZE, 2 * PAGE_SIZE),
            (start, (PAGES + 2) * PAGE_SIZE),
            (start, MAP_END - start),
            (start, PAGE_SIZE.wrapping_neg()),
            (start, start.wrapping_neg()),
            (start, start.wrapping_neg() + PAGE_SIZE),
            (MAP_END - PAGE_SIZE, PAGE_SIZE),
            (MAP_END - PAGE_SIZE, 2 * PAGE_SIZE),
            (MAP_END, PAGE_SIZE),
            (0, PAGE_SIZE),
            (0, MAP_END),
            (IMAGE_START, PAGE_SIZE),
            (STACK_BOTTOM, PAGE_SIZE),
            (STACK_BOTTOM, STACK_SIZE),
            (0xffff_8000_0000_0000, PAGE_SIZE),
            (PAGE_SIZE.wrapping_neg(), PAGE_SIZE),
        ];
        for (address, byte_length) in refused {
            let result = unmap(address, byte_length);
            assert_eq!(result, Err(Error::InvalidArgument), "{byte_length:#x} at {address:#x}");
            before.check();
            neighbour.check();
        }
        // One range may cover several mappings, and a hole makes it invalid.
        assert_eq!(unmap(page(2), PAGE_SIZE), Ok(0));
        assert_eq!(unmap(page(2), PAGE_SIZE), Err(Error::InvalidArgument));
        assert_eq!(unmap(start, PAGES * PAGE_SIZE), Err(Error::InvalidArgument));
        neighbour.check();
        assert!(!kernel_can_read(page(2)));
        assert!(kernel_can_read(page(1)));
        assert!(kernel_can_read(page(3)));
        assert_eq!(unmap(page(3), (PAGES - 2) * PAGE_SIZE), Ok(0));
        assert_eq!(unmap(start, 2 * PAGE_SIZE), Ok(0));
        let again = map((PAGES + 1) * PAGE_SIZE).expect("the memory is free again");
        assert_zero(again, (PAGES + 1) * PAGE_SIZE);
        assert_eq!(unmap(again as u64, (PAGES + 1) * PAGE_SIZE), Ok(0));
    }

    /// Single pages far apart leave no room for a long run, long before the quota is used up.
    fn check_window() {
        const RUN: u64 = 32;
        const RUNS: u64 = (MAP_END - MAP_START) / PAGE_SIZE / RUN;
        const { assert!(RUNS + RUN <= QUOTA) };
        for _ in 0..RUNS {
            let run = map(RUN * PAGE_SIZE).expect("a run is free") as u64;
            assert_eq!(unmap(run, (RUN - 1) * PAGE_SIZE), Ok(0));
        }
        assert_eq!(map(RUN * PAGE_SIZE), Err(Error::LimitReached));
        let shorter = map((RUN - 1) * PAGE_SIZE).expect("a shorter run is free");
        assert_zero(shorter, (RUN - 1) * PAGE_SIZE);
    }

    /// A failed call must give back the pages that it got.
    fn run_out_of_memory() {
        const AVAILABLE: u64 = 100;
        for _ in 0..10 {
            assert_eq!(map(QUOTA * PAGE_SIZE), Err(Error::OutOfMemory));
        }
        let pages = map(AVAILABLE * PAGE_SIZE).expect("some memory is left");
        assert_zero(pages, AVAILABLE * PAGE_SIZE);
    }

    fn check_children() {
        const MOST: usize = abi_limits::CHILDREN;
        // Children count while they run and after they have ended.
        for milliseconds in [200, 0] {
            let argument = exiter::argument(milliseconds, 3);
            let children: [u64; MOST] =
                core::array::from_fn(|_| spawn("exiter", argument).expect("fewer than the limit"));
            if milliseconds == 0 {
                system::sleep(Duration::from_millis(100));
            }
            assert_eq!(spawn("exiter", argument), Err(Error::LimitReached));
            assert_eq!(wait(children[7]), Ok(ExitStatus::Exited(3)));
            let one_more = spawn("exiter", argument).expect("one place is free");
            assert_eq!(spawn("exiter", argument), Err(Error::LimitReached));
            for child in
                children.into_iter().filter(|&child| child != children[7]).chain([one_more])
            {
                assert_eq!(wait(child), Ok(ExitStatus::Exited(3)));
            }
        }
    }

    /// Returns the first error.
    fn start_endless_children() -> Error {
        for _ in 0..=abi_limits::CHILDREN {
            if let Err(error) = spawn("exiter", exiter::argument(exiter::FOREVER, 0)) {
                return error;
            }
        }
        panic!("no limit on children")
    }

    fn fill_process_table() {
        /// Fewer than one process can have, and each of them starts as many as it can.
        const FILLERS: usize = 5;
        for _ in 0..FILLERS {
            // The later ones may find the table full already.
            match spawn("limits", limits::FILLER) {
                Ok(filler) => assert_eq!(wait(filler), Ok(ExitStatus::Exited(0))),
                Err(error) => assert_eq!(error, Error::LimitReached),
            }
        }
        while spawn("exiter", exiter::argument(exiter::FOREVER, 0)).is_ok() {}
        assert_eq!(spawn("hello", 0), Err(Error::LimitReached));
    }
}

user::host_main!();
