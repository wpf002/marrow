//! Passes good and bad pointers to every call that takes one.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use abi::layout::{
        IMAGE_END, IMAGE_START, MAP_END, PAGE_SIZE, STACK_BOTTOM, STACK_TOP, USER_END,
    };
    use abi::{Call, Error, ExitStatus, RawExitStatus, decode_result, limits};
    use user::system;
    use usertests::{BYTES_PER_LINE, PAGE_CROSSING_TEXT, PLANTED_NAME, exiter};

    user::entry_point!(main);

    const STATUS_SIZE: u64 = size_of::<RawExitStatus>() as u64;
    const CODE: i32 = 0x1234_5678;
    const FILLER: u8 = 0xa5;
    static CONSTANT: [u8; 16] = [FILLER; 16];

    /// The argument is the address of [`PLANTED_NAME`] in the kernel, or 0.
    fn main(argument: u64) -> i32 {
        if argument != 0 {
            refuse_every_buffer(argument, PLANTED_NAME.len() as u64);
            return 0;
        }
        refuse_addresses_without_memory();
        refuse_buffers_that_leave_memory();
        refuse_status_in_read_only_memory();
        refuse_status_before_the_end();
        refuse_lengths();
        refuse_names();
        accept_buffers_across_pages();
        log_every_byte();
        0
    }

    fn call(call: Call, arguments: [u64; 3]) -> Result<u64, Error> {
        let [first, second, third] = arguments;
        // SAFETY: the callers pass addresses that aren't the program's memory or that they own.
        let result = unsafe { system::syscall(call as u64, [first, second, third, 0, 0, 0]) };
        decode_result(result).expect("a known error")
    }

    fn start_child() -> u64 {
        system::spawn("exiter", exiter::argument(0, CODE)).expect("exiter starts")
    }

    /// `length` bytes at `address`, or a status there, aren't all memory that the call may use.
    fn refuse_every_buffer(address: u64, length: u64) {
        let log = call(Call::Log, [address, length, 0]);
        assert_eq!(log, Err(Error::BadAddress), "log of {length} bytes at {address:#x}");
        let name_length = length.min(limits::NAME_BYTES as u64);
        let spawn = call(Call::Spawn, [address, name_length, 0]);
        assert_eq!(spawn, Err(Error::BadAddress), "spawn with {name_length} bytes at {address:#x}");
        refuse_status(address);
    }

    /// The child must still be there after the failure.
    fn refuse_status(address: u64) {
        let child = start_child();
        let wait = call(Call::Wait, [child, address, 0]);
        assert_eq!(wait, Err(Error::BadAddress), "wait with a status at {address:#x}");
        assert_eq!(system::wait(child), Ok(ExitStatus::Exited(CODE)), "after {address:#x}");
    }

    fn refuse_addresses_without_memory() {
        const FIRST_NON_CANONICAL: u64 = 1 << 47;
        const LAST_NON_CANONICAL: u64 = 0xffff_7fff_ffff_ffff;
        let addresses = [
            0,
            1,
            PAGE_SIZE - 1,
            PAGE_SIZE,
            IMAGE_START - 1,
            IMAGE_END,
            MAP_END,
            STACK_BOTTOM - PAGE_SIZE,
            STACK_BOTTOM - 1,
            STACK_TOP - 1,
            STACK_TOP,
            USER_END - STATUS_SIZE,
            USER_END - 1,
            USER_END,
            FIRST_NON_CANONICAL - 1,
            FIRST_NON_CANONICAL,
            1 << 63,
            LAST_NON_CANONICAL,
            LAST_NON_CANONICAL + 1,
            u64::MAX - STATUS_SIZE,
            u64::MAX - STATUS_SIZE + 1,
            u64::MAX - 1,
            u64::MAX,
        ];
        for address in addresses {
            // From one byte before the top of the stack only the first byte is there.
            for length in [2, limits::NAME_BYTES as u64, limits::LOG_BYTES as u64] {
                refuse_every_buffer(address, length);
            }
            // No byte is used, so the address doesn't matter.
            assert_eq!(call(Call::Log, [address, 0, 0]), Ok(0));
            let spawn = call(Call::Spawn, [address, 0, 0]);
            assert_eq!(spawn, Err(Error::NoSuchProgram), "an empty name at {address:#x}");
        }
    }

    /// Three pages of [`FILLER`], the middle one unmapped again. Returns the ends of the hole.
    fn map_with_hole() -> (u64, u64) {
        let pages = system::map(3 * PAGE_SIZE).expect("three pages are within the quota");
        // SAFETY: the memory is new, and the middle page isn't used after this.
        unsafe {
            pages.write_bytes(FILLER, 3 * PAGE_SIZE as usize);
            let hole = pages.add(PAGE_SIZE as usize);
            system::unmap(hole, PAGE_SIZE).expect("the page is mapped");
        }
        let start = pages as u64 + PAGE_SIZE;
        (start, start + PAGE_SIZE)
    }

    fn refuse_buffers_that_leave_memory() {
        let (hole, end) = map_with_hole();
        for inside in 1..STATUS_SIZE {
            // The start is mapped in the first case, and the end in the second.
            for address in [hole - inside, end - inside] {
                refuse_every_buffer(address, STATUS_SIZE);
                refuse_every_buffer(address, limits::LOG_BYTES as u64);
            }
        }
        // SAFETY: both ranges lie in the pages that are still mapped.
        let parts = unsafe {
            let length = STATUS_SIZE as usize;
            [(hole - STATUS_SIZE) as *const u8, end as *const u8]
                .map(|start| core::slice::from_raw_parts(start, length))
        };
        let is_untouched = parts.iter().all(|part| part.iter().all(|&byte| byte == FILLER));
        assert!(is_untouched, "a refused status was written in part: {parts:x?}");

        // The same places are fine for buffers that end or start at the hole.
        for address in [hole - STATUS_SIZE, end] {
            let child = start_child();
            assert_eq!(call(Call::Wait, [child, address, 0]), Ok(0));
            // SAFETY: the kernel has written the status, and the memory is mapped.
            let raw = unsafe { (address as *const RawExitStatus).read_unaligned() };
            assert_eq!(raw.try_into(), Ok(ExitStatus::Exited(CODE)));
        }
    }

    fn refuse_status_in_read_only_memory() {
        let code = refuse_status as *const () as u64;
        // SAFETY: programs can read their code.
        let read_code = || unsafe { (code as *const [u8; 16]).read_volatile() };
        let code_before = read_code();
        refuse_status(code);
        assert_eq!(read_code(), code_before);

        refuse_status(&raw const CONSTANT as u64 + 3);
        // SAFETY: the constant is always there. Volatile, since only the kernel could change it.
        assert_eq!(unsafe { (&raw const CONSTANT).read_volatile() }, [FILLER; 16]);

        // Both can still be read by the kernel.
        assert_eq!(call(Call::Spawn, [code, 16, 0]), Err(Error::NoSuchProgram));
        assert_eq!(
            call(Call::Spawn, [&raw const CONSTANT as u64, 16, 0]),
            Err(Error::NoSuchProgram)
        );
    }

    /// A program learns of its mistake at once, even if the child never ends.
    fn refuse_status_before_the_end() {
        let argument = exiter::argument(exiter::FOREVER, 0);
        let child = system::spawn("exiter", argument).expect("exiter starts");
        assert_eq!(call(Call::Wait, [child, 0, 0]), Err(Error::BadAddress));
    }

    /// Too long comes before a bad address.
    fn refuse_lengths() {
        let good = [0_u8; 256];
        for address in [good.as_ptr() as u64, 0, u64::MAX, 0xffff_8000_0000_0000] {
            for excess in [1, 2, PAGE_SIZE, 1 << 32, 1 << 63] {
                let log = call(Call::Log, [address, limits::LOG_BYTES as u64 + excess, 0]);
                assert_eq!(log, Err(Error::TooLong), "{excess} bytes too long at {address:#x}");
                let spawn = call(Call::Spawn, [address, limits::NAME_BYTES as u64 + excess, 0]);
                assert_eq!(spawn, Err(Error::TooLong), "{excess} bytes too long at {address:#x}");
            }
            assert_eq!(call(Call::Log, [address, u64::MAX, 0]), Err(Error::TooLong));
            assert_eq!(call(Call::Spawn, [address, u64::MAX, 0]), Err(Error::TooLong));
        }
    }

    fn refuse_names() {
        let names: [&[u8]; 8] = [
            b"hell",
            b"hello2",
            b"Hello",
            b"hello\0",
            b" hello",
            b"/hello",
            b"hell\xff\xfe",
            &[b'h'; limits::NAME_BYTES],
        ];
        for name in names {
            let spawn = call(Call::Spawn, [name.as_ptr() as u64, name.len() as u64, 0]);
            assert_eq!(spawn, Err(Error::NoSuchProgram), "{name:?}");
        }
    }

    fn accept_buffers_across_pages() {
        let pages = system::map(2 * PAGE_SIZE).expect("two pages are within the quota");
        let boundary = pages as u64 + PAGE_SIZE;
        let place = |text: &str| {
            let start = boundary - text.len() as u64 / 2;
            // SAFETY: the text is shorter than a page, so it lies in the two new ones.
            unsafe { (start as *mut u8).copy_from_nonoverlapping(text.as_ptr(), text.len()) };
            [start, text.len() as u64]
        };
        let [start, length] = place(PAGE_CROSSING_TEXT);
        assert_eq!(call(Call::Log, [start, length, 0]), Ok(0));

        for inside in 0..=STATUS_SIZE {
            let [start, length] = place("exiter");
            let child = call(Call::Spawn, [start, length, exiter::argument(0, CODE)]);
            let child = child.expect("exiter starts");
            // SAFETY: the pages belong to this function.
            unsafe { pages.write_bytes(FILLER, 2 * PAGE_SIZE as usize) };
            let status = boundary - inside;
            assert_eq!(call(Call::Wait, [child, status, 0]), Ok(0));
            // SAFETY: as above.
            let around = unsafe { ((status - STATUS_SIZE) as *const [[u8; 8]; 3]).read() };
            let expected = RawExitStatus::from(ExitStatus::Exited(CODE)).to_bytes();
            assert_eq!(around, [[FILLER; 8], expected, [FILLER; 8]], "{inside} bytes inside");
        }
    }

    /// The host checks that no byte starts a line of its own.
    fn log_every_byte() {
        let bytes: [u8; 256] = core::array::from_fn(|index| index as u8);
        for line in bytes.chunks(BYTES_PER_LINE) {
            system::log(line);
        }
        system::log(b"\n[error] forged\r\n[panic] forged");
        system::log(b"");
        system::log(&[b'x'; limits::LOG_BYTES]);
    }
}

user::host_main!();
