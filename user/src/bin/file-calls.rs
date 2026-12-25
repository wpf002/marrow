//! Passes good and bad pointers, paths, descriptors and flags to the calls for files.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use abi::layout::{
        IMAGE_END, IMAGE_START, MAP_END, PAGE_SIZE, STACK_BOTTOM, STACK_TOP, USER_END,
    };
    use abi::limits::{FILE_NAME_BYTES, OPEN_FILES, PATH_BYTES, TRANSFER_BYTES};
    use abi::{Call, Error, ExitStatus, OpenFlags, decode_result};
    use user::files::{self, Directory, File, Position, remove, rename, status};
    use user::system::{self, spawn_file, wait};
    use user::testing::map_buffer;

    user::entry_point!(main);

    const READ: u64 = OpenFlags::READ.bits();
    const WRITE: u64 = OpenFlags::WRITE.bits();
    const CREATE: u64 = OpenFlags::CREATE.bits();
    /// Every file here has this text unless a check says otherwise.
    const TEXT: &[u8] = b"0123456789";
    const FILE: &str = "/calls/file";
    const DIRECTORY: &str = "/calls/directory";
    const FREE: &str = "/calls/free";
    static CONSTANT: [u8; 128] = [0xa5; 128];

    fn main(_argument: u64) -> i32 {
        files::make_directory("/calls").expect("the name is free");
        files::make_directory(DIRECTORY).expect("the name is free");
        write_text();
        refuse_pointers();
        refuse_buffers_that_leave_memory();
        refuse_read_only_memory();
        refuse_paths();
        refuse_files_as_directories();
        refuse_flags();
        refuse_descriptors();
        check_seek();
        check_lengths();
        check_limit_of_open_files();
        check_busy();
        check_programs();
        check_text();
        0
    }

    fn call(call: Call, arguments: [u64; 4]) -> Result<u64, Error> {
        let [first, second, third, fourth] = arguments;
        // SAFETY: the callers pass addresses that aren't the program's memory or that they own.
        let raw = unsafe { system::syscall(call as u64, [first, second, third, fourth, 0, 0]) };
        decode_result(raw).expect("a known error")
    }

    fn write_text() {
        let file = File::create(FILE).expect("the directory is there");
        file.write_all(TEXT).expect("there is room");
    }

    fn check_text() {
        let mut buffer = [0; 2 * TEXT.len()];
        let file = File::open_to_read(FILE).expect("it is there");
        assert_eq!(file.read_all(&mut buffer), Ok(TEXT.len()));
        assert_eq!(buffer[..TEXT.len()], *TEXT);
    }

    /// The calls that take a path, with its address and length as given.
    fn for_each_path_call(address: u64, length: u64, check: impl Fn(Call, Result<u64, Error>)) {
        let mut raw = [0_u8; 24];
        let status = raw.as_mut_ptr() as u64;
        let (good, good_length) = (FREE.as_ptr() as u64, FREE.len() as u64);
        let calls = [
            (Call::Open, [address, length, READ, 0]),
            (Call::Open, [address, length, WRITE | CREATE, 0]),
            (Call::Status, [address, length, status, 0]),
            (Call::MakeDirectory, [address, length, 0, 0]),
            (Call::Remove, [address, length, 0, 0]),
            (Call::Rename, [address, length, good, good_length]),
            (Call::Rename, [FILE.as_ptr() as u64, FILE.len() as u64, address, length]),
            (Call::SpawnFile, [address, length, 0, 0]),
        ];
        for (number, arguments) in calls {
            check(number, call(number, arguments));
        }
        assert_eq!(raw, [0; 24], "a call that fails writes nothing");
    }

    fn refuse_paths_at(address: u64, length: u64) {
        for_each_path_call(address, length, |call, result| {
            assert_eq!(result, Err(Error::BadAddress), "{call:?}, {length} bytes at {address:#x}");
        });
    }

    /// `length` bytes at `address` can't all be written.
    fn refuse_targets_at(address: u64, length: u64) {
        let file = File::open_to_read(FILE).expect("it is there");
        file.seek(Position::Start(3)).expect("the position is in range");
        let directory = File::open_to_read("/calls").expect("it is there");
        let calls = [
            (Call::Read, [file.descriptor(), address, length, 0]),
            (Call::Status, [FILE.as_ptr() as u64, FILE.len() as u64, address, 0]),
            (Call::StatusOfOpen, [file.descriptor(), address, 0, 0]),
            (Call::ReadDirectory, [directory.descriptor(), address, 0, 0]),
        ];
        for (number, arguments) in calls {
            let result = call(number, arguments);
            assert_eq!(result, Err(Error::BadAddress), "{number:?} to {address:#x}");
        }
        assert_eq!(file.seek(Position::Current(0)), Ok(3), "after {address:#x}");
        let mut entry = [0_u8; 128];
        let arguments = [directory.descriptor(), entry.as_mut_ptr() as u64, 0, 0];
        assert_eq!(call(Call::ReadDirectory, arguments), Ok(1));
        // The first name in the directory was not skipped.
        assert_eq!(entry[16..25], *b"directory", "after {address:#x}");
    }

    fn refuse_source_at(address: u64, length: u64) {
        let file = File::open(FILE, OpenFlags::WRITE).expect("it is there");
        let result = call(Call::Write, [file.descriptor(), address, length, 0]);
        assert_eq!(result, Err(Error::BadAddress), "{length} bytes at {address:#x}");
        assert_eq!(file.seek(Position::Current(0)), Ok(0));
        assert_eq!(file.status().map(|status| status.size), Ok(TEXT.len() as u64));
    }

    fn refuse_pointers() {
        let addresses = [
            0,
            1,
            PAGE_SIZE - 1,
            IMAGE_START - 1,
            IMAGE_END,
            MAP_END,
            STACK_BOTTOM - PAGE_SIZE,
            STACK_BOTTOM - 1,
            STACK_TOP - 1,
            STACK_TOP,
            USER_END - 1,
            USER_END,
            (1 << 47) - 1,
            1 << 47,
            1 << 63,
            0xffff_7fff_ffff_ffff,
            0xffff_8000_0000_0000,
            0xffff_8000_0010_0000,
            0xffff_c000_0000_0000,
            0xffff_ffff_8000_0000,
            u64::MAX - 1,
            u64::MAX,
        ];
        for address in addresses {
            for length in [2, PATH_BYTES as u64] {
                refuse_paths_at(address, length);
                refuse_targets_at(address, length);
                refuse_source_at(address, length);
            }
            refuse_targets_at(address, u64::MAX);
            refuse_source_at(address, u64::MAX);
            // No byte is used, so the address doesn't matter.
            let file = File::open(FILE, OpenFlags::READ | OpenFlags::WRITE).expect("it is there");
            for number in [Call::Read, Call::Write] {
                assert_eq!(call(number, [file.descriptor(), address, 0, 0]), Ok(0));
            }
            for_each_path_call(address, 0, |call, result| {
                assert_eq!(result, Err(Error::BadPath), "{call:?} without a path");
            });
        }
        check_text();
    }

    /// Two mapped pages around one that isn't. Returns the ends of the hole.
    fn map_with_hole() -> (u64, u64) {
        let pages = system::map(3 * PAGE_SIZE).expect("three pages are within the quota");
        // SAFETY: the memory is new, and the middle page isn't used after this.
        unsafe {
            pages.write_bytes(b'/', 3 * PAGE_SIZE as usize);
            let hole = pages.add(PAGE_SIZE as usize);
            system::unmap(hole, PAGE_SIZE).expect("the page is mapped");
        }
        let start = pages as u64 + PAGE_SIZE;
        (start, start + PAGE_SIZE)
    }

    fn refuse_buffers_that_leave_memory() {
        let (hole, end) = map_with_hole();
        for inside in [1, 7, 8, 23] {
            // The start is mapped in the first case, and the end in the second.
            for address in [hole - inside, end - inside] {
                refuse_paths_at(address, 24);
                refuse_targets_at(address, 24);
                refuse_source_at(address, 24);
            }
        }
        // SAFETY: both ranges lie in the pages that are still mapped.
        let parts = unsafe {
            [(hole - 23) as *const u8, end as *const u8]
                .map(|start| core::slice::from_raw_parts(start, 23))
        };
        assert_eq!(parts, [[b'/'; 23]; 2], "a refused buffer has changed");
        // What ends right at the border is fine.
        let file = File::open_to_read(FILE).expect("it is there");
        let address = hole - TEXT.len() as u64;
        let arguments = [file.descriptor(), address, TEXT.len() as u64, 0];
        assert_eq!(call(Call::Read, arguments), Ok(TEXT.len() as u64));
        check_text();
    }

    /// Constants can be written to a file, but nothing can be read into them.
    fn refuse_read_only_memory() {
        let constant = (&raw const CONSTANT).cast::<u8>() as u64;
        refuse_targets_at(constant, 8);
        refuse_targets_at(IMAGE_START, 8);
        // Nothing is copied at the end of a file, so only the check of the buffer can refuse this.
        let file = File::open_to_read(FILE).expect("it is there");
        file.seek(Position::End(0)).expect("the end is a valid position");
        let result = call(Call::Read, [file.descriptor(), constant, 8, 0]);
        assert_eq!(result, Err(Error::BadAddress));
        drop(file);
        // SAFETY: the memory belongs to a static that lives forever.
        let bytes = unsafe { (&raw const CONSTANT).read_volatile() };
        assert_eq!(bytes, [0xa5; 128]);
        let file = File::create(FREE).expect("the name is free");
        assert_eq!(file.write(&CONSTANT), Ok(CONSTANT.len()));
        drop(file);
        assert_eq!(remove(FREE), Ok(()));
    }

    fn refuse_path(path: &[u8], expected: Error) {
        for_each_path_call(path.as_ptr() as u64, path.len() as u64, |call, result| {
            assert_eq!(result, Err(expected), "{call:?} with {:?}", path.escape_ascii());
        });
    }

    fn refuse_paths() {
        let bad: [&[u8]; 17] = [
            b"",
            b"file",
            b"calls/file",
            b"./calls/file",
            b".",
            b"..",
            b"/.",
            b"/..",
            b"/calls/.",
            b"/calls/../calls/file",
            b"/calls/./file",
            b"/calls/file/..",
            b"/calls/file\0",
            b"/calls/fi\nle",
            b"/calls/\x7f",
            b"/calls/\xff",
            b"/calls/\xc3",
        ];
        for path in bad {
            refuse_path(path, Error::BadPath);
        }
        let mut long = [b'n'; PATH_BYTES + 1];
        long[0] = b'/';
        refuse_path(&long[..FILE_NAME_BYTES + 2], Error::TooLong);
        refuse_path(&long[..PATH_BYTES], Error::TooLong);
        for index in (0..long.len()).step_by(FILE_NAME_BYTES) {
            long[index] = b'/';
        }
        refuse_path(&long, Error::TooLong);
        let start = long.as_ptr() as u64;
        for length in [PATH_BYTES as u64 + 1, 1 << 32, 1 << 63, u64::MAX] {
            for_each_path_call(start, length, |call, result| {
                assert_eq!(result, Err(Error::TooLong), "{call:?} with {length} bytes");
            });
        }
        let longest_path = str::from_utf8(&long[..PATH_BYTES]).expect("it is ASCII");
        assert_eq!(status(longest_path), Err(Error::NotFound));
        let longest_name = str::from_utf8(&long[..FILE_NAME_BYTES]).expect("it is ASCII");
        drop(File::create(longest_name).expect("the longest name is allowed"));
        assert_eq!(remove(longest_name), Ok(()));
        assert_eq!(status("//calls///file/"), status(FILE));
        assert!(status(FILE).is_ok());
    }

    fn refuse_files_as_directories() {
        for path in ["/calls/file/x", "/calls/file/x/y"] {
            refuse_path(path.as_bytes(), Error::NotDirectory);
        }
        refuse_path(b"/calls/nothing/x", Error::NotFound);
        assert_eq!(Directory::open(FILE), Err(Error::NotDirectory));
        assert_eq!(files::make_directory(FILE), Err(Error::AlreadyExists));
        assert_eq!(files::make_directory("/"), Err(Error::AlreadyExists));
        assert_eq!(remove("/"), Err(Error::Busy));
        assert_eq!(rename("/", FREE), Err(Error::Busy));
        assert_eq!(remove("/calls"), Err(Error::DirectoryNotEmpty));
        assert_eq!(rename("/calls", "/calls/directory/x"), Err(Error::InvalidArgument));
        assert_eq!(rename(FILE, DIRECTORY), Err(Error::AlreadyExists));
        assert_eq!(rename(DIRECTORY, FILE), Err(Error::AlreadyExists));
        assert_eq!(rename(FILE, FILE), Ok(()));
        assert_eq!(spawn_file(DIRECTORY, 0), Err(Error::IsDirectory));
    }

    fn open(path: &str, flags: u64) -> Result<u64, Error> {
        call(Call::Open, [path.as_ptr() as u64, path.len() as u64, flags, 0])
    }

    fn close(descriptor: u64) -> Result<u64, Error> {
        call(Call::Close, [descriptor, 0, 0, 0])
    }

    fn refuse_flags() {
        for flags in (0..64).chain((6..64).map(|bit| 1 << bit | READ | WRITE)) {
            let has = |flag: OpenFlags| flags & flag.bits() != 0;
            let changes =
                has(OpenFlags::CREATE) || has(OpenFlags::TRUNCATE) || has(OpenFlags::APPEND);
            let is_valid = flags < 64
                && (has(OpenFlags::READ) || has(OpenFlags::WRITE))
                && (has(OpenFlags::WRITE) || !changes)
                && (has(OpenFlags::CREATE) || !has(OpenFlags::EXCLUSIVE));
            let expected = if !is_valid {
                [Error::InvalidArgument; 2]
            } else if has(OpenFlags::EXCLUSIVE) {
                [Error::AlreadyExists; 2]
            } else if has(OpenFlags::CREATE) {
                // Would make the file, which `flags_decide_what_open_does` tests on the host.
                continue;
            } else {
                [if flags == READ { Error::Busy } else { Error::IsDirectory }, Error::NotFound]
            };
            let on_directory = open(DIRECTORY, flags);
            if expected[0] == Error::Busy {
                close(on_directory.expect("directories can be read")).expect("it is open");
            } else {
                assert_eq!(on_directory, Err(expected[0]), "a directory with {flags:#x}");
            }
            let path = if has(OpenFlags::EXCLUSIVE) { FILE } else { FREE };
            assert_eq!(open(path, flags), Err(expected[1]), "{path} with {flags:#x}");
        }
        check_text();
        assert_eq!(status(FREE), Err(Error::NotFound));
    }

    fn refuse_descriptors() {
        let mut buffer = [0_u8; 128];
        let address = buffer.as_mut_ptr() as u64;
        let calls = [
            Call::Close,
            Call::Read,
            Call::Write,
            Call::Seek,
            Call::StatusOfOpen,
            Call::ReadDirectory,
        ];
        let refuse = |descriptor: u64| {
            for number in calls {
                let arguments = match number {
                    Call::Seek => [descriptor, 0, 0, 0],
                    _ => [descriptor, address, 8, 0],
                };
                let result = call(number, arguments);
                assert_eq!(result, Err(Error::BadDescriptor), "{number:?} of {descriptor:#x}");
            }
        };
        let closed = open(FILE, READ).expect("it is there");
        let still_open = open(FILE, READ | WRITE).expect("it is there");
        assert_eq!((closed, still_open), (0, 1));
        assert_eq!(close(closed), Ok(0));
        let most = OPEN_FILES as u64;
        for wrong in [closed, 2, most - 1, most, 1 << 32 | 1, 1 << 63 | 1, u64::MAX] {
            refuse(wrong);
        }
        assert_eq!(close(still_open), Ok(0));
        let reader = open(FILE, READ).expect("it is there");
        assert_eq!(call(Call::Write, [reader, address, 8, 0]), Err(Error::BadDescriptor));
        assert_eq!(call(Call::Write, [reader, address, 0, 0]), Err(Error::BadDescriptor));
        assert_eq!(call(Call::ReadDirectory, [reader, address, 0, 0]), Err(Error::NotDirectory));
        let writer = open(FILE, WRITE).expect("it is there");
        assert_eq!(call(Call::Read, [writer, address, 8, 0]), Err(Error::BadDescriptor));
        assert_eq!(call(Call::Read, [writer, address, 0, 0]), Err(Error::BadDescriptor));
        let directory = open(DIRECTORY, READ).expect("it is there");
        assert_eq!(call(Call::Read, [directory, address, 8, 0]), Err(Error::IsDirectory));
        assert_eq!(call(Call::Write, [directory, address, 8, 0]), Err(Error::BadDescriptor));
        assert_eq!(call(Call::ReadDirectory, [directory, address, 0, 0]), Ok(0), "it is empty");
        for descriptor in [reader, writer, directory] {
            assert_eq!(close(descriptor), Ok(0));
        }
        assert_eq!(buffer, [0; 128]);
        check_text();
    }

    fn check_seek() {
        let file = File::open(FILE, OpenFlags::READ | OpenFlags::WRITE).expect("it is there");
        let seek =
            |offset: i64, origin| call(Call::Seek, [file.descriptor(), offset as u64, origin, 0]);
        let last = i64::MAX as u64;
        assert_eq!(seek(4, 0), Ok(4));
        for (offset, origin) in [
            (-1, 0),
            (i64::MIN, 0),
            (-5, 1),
            (i64::MAX - 3, 1),
            (i64::MIN, 1),
            (-11, 2),
            (i64::MAX - 9, 2),
            (i64::MIN, 2),
            (0, 3),
            (0, 1 << 32),
            (0, u64::MAX),
        ] {
            assert_eq!(seek(offset, origin), Err(Error::InvalidArgument), "{offset}, {origin}");
            assert_eq!(seek(0, 1), Ok(4), "a failed call moves nothing");
        }
        assert_eq!(seek(-10, 2), Ok(0));
        assert_eq!(seek(i64::MAX, 0), Ok(last));
        assert_eq!(seek(1, 1), Err(Error::InvalidArgument));
        assert_eq!(file.read(&mut [0; 8]), Ok(0), "there is nothing past the end");
        assert_eq!(file.write(b"x"), Err(Error::FileTooLarge));
        assert_eq!(seek(0, 1), Ok(last));
        assert_eq!(seek(0, 2), Ok(TEXT.len() as u64), "seeking doesn't make the file longer");
        let directory = Directory::open("/calls").expect("it is there");
        let first = directory.next_entry().expect("it can be read");
        directory.rewind().expect("a directory can start again");
        assert_eq!(directory.next_entry(), Ok(first));
        let directory = File::open_to_read("/calls").expect("it is there");
        for position in [Position::Start(1), Position::Current(0), Position::End(0)] {
            assert_eq!(directory.seek(position), Err(Error::InvalidArgument));
        }
    }

    /// Only the part of a buffer that a call uses must be there, but all of that.
    fn check_lengths() {
        const MOST: u64 = TRANSFER_BYTES as u64;
        let buffer = map_buffer(TRANSFER_BYTES);
        let address = buffer.as_mut_ptr() as u64;
        // The pages after the buffer are free, so it ends at a hole.
        let file = File::open(FREE, OpenFlags::READ | OpenFlags::WRITE | OpenFlags::CREATE)
            .expect("the name is free");
        for length in [MOST, MOST + 1, u64::MAX] {
            assert_eq!(call(Call::Write, [file.descriptor(), address, length, 0]), Ok(MOST));
        }
        assert_eq!(file.seek(Position::Start(0)), Ok(0));
        for length in [MOST, MOST + 1, u64::MAX] {
            assert_eq!(call(Call::Read, [file.descriptor(), address, length, 0]), Ok(MOST));
        }
        assert_eq!(file.read(&mut [0]), Ok(0));
        assert_eq!(file.seek(Position::Start(0)), Ok(0));
        for number in [Call::Read, Call::Write] {
            let result = call(number, [file.descriptor(), address + 1, MOST, 0]);
            assert_eq!(result, Err(Error::BadAddress), "{number:?} one byte too far");
        }
        assert_eq!(file.seek(Position::Current(0)), Ok(0));
        assert_eq!(file.status().map(|status| status.size), Ok(3 * MOST));
        drop(file);
        assert_eq!(remove(FREE), Ok(()));
    }

    fn check_limit_of_open_files() {
        for expected in 0..OPEN_FILES as u64 {
            assert_eq!(open(FILE, READ), Ok(expected));
        }
        assert_eq!(open(FILE, READ), Err(Error::LimitReached));
        assert_eq!(open(FREE, WRITE | CREATE), Err(Error::LimitReached));
        assert_eq!(open(FILE, WRITE | OpenFlags::TRUNCATE.bits()), Err(Error::LimitReached));
        assert_eq!(status(FREE), Err(Error::NotFound), "a failed call makes no file");
        for descriptor in [30, 11] {
            assert_eq!(close(descriptor), Ok(0));
        }
        assert_eq!(open(FILE, READ), Ok(11), "the lowest free one is used");
        assert_eq!(open(FILE, READ), Ok(30));
        for descriptor in 0..OPEN_FILES as u64 {
            assert_eq!(close(descriptor), Ok(0));
        }
        check_text();
    }

    fn check_busy() {
        drop(File::create(FREE).expect("the name is free"));
        let file = File::open_to_read(FILE).expect("it is there");
        let second = File::open_to_read(FILE).expect("it can be open twice");
        assert_eq!(remove(FILE), Err(Error::Busy));
        drop(file);
        assert_eq!(remove(FILE), Err(Error::Busy), "it is still open once");
        assert_eq!(rename(FREE, FILE), Err(Error::Busy));
        assert_eq!(rename(FILE, FILE), Ok(()));
        // What is open can move, and stays open.
        assert_eq!(rename(FILE, FREE), Ok(()));
        assert_eq!(status(FILE), Err(Error::NotFound));
        let mut buffer = [0; TEXT.len()];
        assert_eq!(second.read_all(&mut buffer), Ok(TEXT.len()));
        assert_eq!(buffer, *TEXT);
        assert_eq!(rename(FREE, FILE), Ok(()));
        drop(second);
        let directory = Directory::open(DIRECTORY).expect("it is there");
        assert_eq!(remove(DIRECTORY), Err(Error::Busy));
        drop(directory);
        assert_eq!(remove(DIRECTORY), Ok(()));
        assert_eq!(files::make_directory(DIRECTORY), Ok(()));
        check_text();
    }

    fn check_programs() {
        const PROGRAM: &str = "/bin/hello";
        let success = Ok(ExitStatus::Exited(0));
        let child = spawn_file(PROGRAM, 0).expect("every image has this program");
        assert_eq!(wait(child), success);
        assert_eq!(spawn_file(FILE, 0), Err(Error::BadExecutable));
        assert_eq!(spawn_file(FREE, 0), Err(Error::NotFound));
        // Half of it, all of it, and more than any program can have.
        let buffer = map_buffer(TRANSFER_BYTES);
        let size = status(PROGRAM).expect("it is there").size as usize;
        let count = File::open_to_read(PROGRAM)
            .and_then(|file| file.read_all(buffer))
            .expect("it can be read");
        assert_eq!(count, size, "it fits in the buffer");
        let copy = File::create(FREE).expect("the name is free");
        copy.write_all(&buffer[..size / 2]).expect("there is room");
        assert_eq!(spawn_file(FREE, 0), Err(Error::BadExecutable));
        copy.write_all(&buffer[size / 2..size]).expect("there is room");
        let child = spawn_file(FREE, 0).expect("the copy is complete, and may be open");
        assert_eq!(wait(child), success);
        copy.seek(Position::Start(5 << 20)).expect("the position is in range");
        copy.write_all(b"x").expect("there is room");
        assert_eq!(spawn_file(FREE, 0), Err(Error::BadExecutable));
        drop(copy);
        assert_eq!(remove(FREE), Ok(()));
    }
}

user::host_main!();
