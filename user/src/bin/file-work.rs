//! Writes files in many ways and reads them back.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use abi::{Error, FileKind, Mode, OpenFlags, SYSTEM_USER};
    use user::files::{self, Directory, File, Position, remove, rename, status, sync};
    use user::random::Random;
    use user::testing::map_buffer;
    use user::text::Line;
    use usertests::files::{
        ABSENT, ANSWERS_WANTED, APPENDED, BROKEN_DIRECTORY, BROKEN_FILE, CROWDED, CROWDED_FILES,
        CROWDED_SEED, DIRECTORIES, EMPTY, Extent, FAILING_SYNC_BYTES, INTACT_BYTES, INTACT_FILE,
        INTACT_SEED, LARGE, NESTED, OVERWRITTEN, RENAMED, REPLACED, SILENCE_WANTED, SMALL, TREE,
        TestFile, WITH_HOLES, argument, fill_pattern,
    };
    use usertests::first_version;

    user::entry_point!(main);

    /// Neither a multiple of a block nor of what one call moves.
    const PIECE: usize = 150_001;

    fn main(argument: u64) -> i32 {
        let low_bits = argument as u32;
        match argument {
            argument::WRITE => write_tree(),
            argument::CHECK => check_tree(),
            argument::FILL => fill_disk(),
            argument::READ_ONLY => change_nothing(),
            argument::SYNC => sync().expect("the disk works"),
            argument::SYNC_SILENT_DISK => sync_silent_disk(),
            argument::READ_DAMAGED => read_damaged(),
            argument::FIRST_VERSION => use_first_version(),
            _ if argument & argument::WORK != 0 => work(low_bits),
            _ if argument & argument::FAILING_SYNC != 0 => fail_to_sync(low_bits),
            _ => panic!("unknown argument {argument:#x}"),
        }
        0
    }

    /// For paths, which are all shorter than a line of the log.
    fn text(line: &Line) -> &str {
        str::from_utf8(line.as_bytes()).expect("formatted text is UTF-8")
    }

    macro_rules! path {
        ($($argument:tt)*) => { text(&Line::format(format_args!($($argument)*))) };
    }

    fn write_pattern(file: &File, extent: &Extent, buffer: &mut [u8]) -> Result<(), Error> {
        let end = extent.start + extent.length;
        let mut offset = extent.start;
        while offset < end {
            let count = buffer.len().min((end - offset) as usize);
            fill_pattern(extent.seed, offset, &mut buffer[..count]);
            file.write_all(&buffer[..count])?;
            offset += count as u64;
        }
        Ok(())
    }

    fn write_extents(path: &str, file: &TestFile, buffer: &mut [u8]) {
        let target = File::create(path).expect("the file can be made");
        for extent in file.extents {
            target.seek(Position::Start(extent.start)).expect("the position is in range");
            write_pattern(&target, extent, buffer).expect("there is room");
        }
    }

    fn write_tree() {
        let buffer = map_buffer(PIECE);
        for path in DIRECTORIES {
            files::make_directory(path).expect("its parent is there");
        }
        for file in [&SMALL, &EMPTY, &LARGE, &NESTED, &OVERWRITTEN, &WITH_HOLES] {
            write_extents(file.path, file, buffer);
        }
        for extent in APPENDED.extents {
            let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::APPEND;
            let file = File::open(APPENDED.path, flags).expect("the file can be made");
            write_pattern(&file, extent, buffer).expect("there is room");
        }
        write_extents("/before", &RENAMED, buffer);
        rename("/before", RENAMED.path).expect("the new name is free");
        write_extents(REPLACED.path, &LARGE, buffer);
        write_extents("/replacement", &REPLACED, buffer);
        rename("/replacement", REPLACED.path).expect("a file replaces a file");
        write_extents("/removed", &RENAMED, buffer);
        remove("/removed").expect("nobody has it open");
        files::make_directory("/removed-directory").expect("the name is free");
        remove("/removed-directory").expect("it is empty");
        for number in 0..CROWDED_FILES {
            let file = File::create(path!("{CROWDED}/{number}")).expect("the file can be made");
            write_pattern(&file, &crowded_extent(number), buffer).expect("there is room");
        }
        check_tree();
        sync().expect("the disk works");
        check_tree();
    }

    fn crowded_extent(number: u64) -> Extent {
        Extent { start: 0, length: number * 100, seed: CROWDED_SEED + number }
    }

    fn check_file(path: &str, expected: &TestFile, buffer: &mut [u8], wanted: &mut [u8]) {
        let size = expected.size();
        let found = status(path).unwrap_or_else(|error| panic!("{path}: {error:?}"));
        assert_eq!((found.kind, found.size), (FileKind::File, size), "{path}");
        let file = File::open_to_read(path).expect("it is there");
        assert_eq!(file.status(), Ok(found));
        let mut offset = 0;
        loop {
            let count = file.read_all(buffer).expect("it can be read");
            expected.fill_expected(offset, &mut wanted[..count]);
            assert!(buffer[..count] == wanted[..count], "{path} differs after {offset}");
            offset += count as u64;
            if count < buffer.len() {
                break;
            }
        }
        assert_eq!(offset, size, "{path}");
    }

    fn check_tree() {
        let (buffer, wanted) = (map_buffer(PIECE), map_buffer(PIECE));
        for file in TREE {
            check_file(file.path, file, buffer, wanted);
        }
        for path in ABSENT {
            assert_eq!(status(path), Err(Error::NotFound), "{path}");
        }
        for path in DIRECTORIES {
            assert_eq!(status(path).map(|status| status.kind), Ok(FileKind::Directory));
        }
        let directory = Directory::open(CROWDED).expect("it is there");
        for _ in 0..2 {
            check_crowded_directory(&directory, buffer, wanted);
            directory.rewind().expect("a directory can start again");
        }
        give_back(buffer);
        give_back(wanted);
    }

    fn give_back(buffer: &'static mut [u8]) {
        let length = (buffer.len() as u64).next_multiple_of(abi::layout::PAGE_SIZE);
        // SAFETY: the memory came from `map_buffer`, and its only reference ends here.
        unsafe { user::system::unmap(buffer.as_mut_ptr(), length) }.expect("it is mapped");
    }

    fn check_crowded_directory(directory: &Directory, buffer: &mut [u8], wanted: &mut [u8]) {
        let mut seen = [false; CROWDED_FILES as usize];
        while let Some(entry) = directory.next_entry().expect("it can be read") {
            let number: u64 = entry.name().parse().expect("the names are numbers");
            assert!(!core::mem::replace(&mut seen[number as usize], true), "{number} twice");
            let file = File::open_to_read(path!("{CROWDED}/{number}")).expect("it is there");
            let found = file.status().expect("it is open");
            assert_eq!((entry.kind(), entry.node()), (FileKind::File, found.node));
            assert_eq!(found.size, number * 100);
            let count = file.read_all(buffer).expect("it can be read");
            fill_pattern(CROWDED_SEED + number, 0, &mut wanted[..count]);
            assert!(count as u64 == found.size && buffer[..count] == wanted[..count], "{number}");
        }
        assert!(seen.iter().all(|&is_there| is_there));
    }

    fn fill_disk() {
        const FILES: u64 = 3;
        /// Room for directories, however little the files leave, but not for a piece of a file.
        const SPARE: Extent = Extent { start: 0, length: 40_000, seed: 0 };
        const { assert!(SPARE.length < PIECE as u64) };
        let buffer = map_buffer(PIECE);
        write_extents("/keep", &SMALL, buffer);
        for round in 0..2 {
            let spare = File::create("/spare").expect("there is room");
            write_pattern(&spare, &SPARE, buffer).expect("there is room");
            drop(spare);
            let mut written = 0;
            for number in 0..FILES {
                let Ok(file) = File::create(path!("/filler-{number}")) else { continue };
                let whole = Extent { start: 0, length: u64::MAX / 2, seed: number };
                assert_eq!(write_pattern(&file, &whole, buffer), Err(Error::NoSpace));
                written += file.status().expect("it is open").size;
            }
            user::log!("round {round}: {} KiB fit", written >> 10);
            remove("/spare").expect("a full disk lets files go");
            sync().expect("a full disk can be synced");
            fill_with_directories();
            sync().expect("a full disk can be synced");
            check_filler(0, buffer);
            for number in 0..FILES {
                match remove(path!("/filler-{number}")) {
                    Ok(()) => {}
                    Err(error) => assert!(error == Error::NotFound && number > 0, "{error:?}"),
                }
            }
            sync().expect("the disk works");
        }
        files::make_directory("/room-again").expect("there is room again");
        check_file("/keep", &SMALL, buffer, map_buffer(PIECE));
    }

    /// Uses up what is too little for a piece of a file, and gives it back.
    fn fill_with_directories() {
        const MOST: u32 = 1000;
        files::make_directory("/crumbs").expect("the spare file has made room");
        let count = (0..MOST)
            .find(|number| match files::make_directory(path!("/crumbs/{number}")) {
                Ok(()) => false,
                Err(error) => {
                    assert_eq!(error, Error::NoSpace);
                    true
                }
            })
            .expect("the disk can't have room for all of them");
        for number in 0..count {
            remove(path!("/crumbs/{number}")).expect("a full disk lets files go");
        }
        remove("/crumbs").expect("it is empty again");
    }

    /// What was written before the disk was full is there.
    fn check_filler(number: u64, buffer: &mut [u8]) {
        let file = File::open_to_read(path!("/filler-{number}")).expect("the first one had room");
        let mut wanted = [0; 512];
        let end = file.seek(Position::End(-(wanted.len() as i64))).expect("it is long");
        let count = file.read_all(buffer).expect("it can be read");
        fill_pattern(number, end, &mut wanted);
        assert_eq!(buffer[..count], wanted);
    }

    fn change_nothing() {
        let flags = OpenFlags::WRITE | OpenFlags::CREATE;
        assert_eq!(File::open("/new", flags), Err(Error::ReadOnly));
        assert_eq!(files::make_directory("/new"), Err(Error::ReadOnly));
        for path in ["/bin/hello", INTACT_FILE] {
            if status(path).is_ok() {
                assert_eq!(File::open(path, OpenFlags::WRITE), Err(Error::ReadOnly));
                assert_eq!(File::create(path), Err(Error::ReadOnly));
                assert_eq!(remove(path), Err(Error::ReadOnly));
                assert_eq!(rename(path, "/new"), Err(Error::ReadOnly));
            }
        }
        assert_eq!(status("/new"), Err(Error::NotFound));
    }

    fn expect_text(path: &str, expected: &[u8]) {
        let mut text = [0; 64];
        let file = File::open_to_read(path).expect("the file is there");
        let count = file.read_all(&mut text).expect("the file can be read");
        assert!(text[..count] == *expected, "{path} has another text");
    }

    /// Nothing on such a volume has an owner, so all belongs to the system until that is changed.
    fn use_first_version() {
        let (path, contents) = first_version::NEW;
        let is_changed = status(path).is_ok();
        let (text, text_contents) = first_version::TEXT;
        let owner_of = |path: &str| status(path).map(|status| (status.owner, status.mode));
        let default = (SYSTEM_USER, Mode::PROGRAM);
        let given_away = (first_version::NEW_OWNER, Mode::PRIVATE_FILE);
        assert_eq!(owner_of(text), Ok(if is_changed { given_away } else { default }));
        expect_text(text, text_contents);
        for number in 0..first_version::NUMBERED_FILES {
            let path = Line::format(format_args!("{}/{number}", first_version::NUMBERED_DIRECTORY));
            assert_eq!(owner_of(self::text(&path)), Ok(default));
            expect_text(self::text(&path), Line::format(format_args!("{number}")).as_bytes());
        }
        let file = File::open_to_read(first_version::FILE_WITH_HOLE).expect("the file is there");
        file.seek(Position::Start(first_version::HOLE_BYTES - 1)).expect("the file is that long");
        let mut end = [0xff; 13];
        assert_eq!(file.read_all(&mut end), Ok(end.len()));
        assert!(end[0] == 0 && end[1..] == *first_version::AFTER_HOLE);

        if is_changed {
            expect_text(path, contents);
            return;
        }
        File::create(path).and_then(|file| file.write_all(contents)).expect("there is room");
        let (owner, mode) = given_away;
        files::set_access(text, Some(owner), Some(mode)).expect("the system can");
        sync().expect("the disk works");
    }

    fn read_damaged() {
        change_nothing();
        let (buffer, wanted) = (map_buffer(PIECE), map_buffer(PIECE));
        let file = File::open_to_read(INTACT_FILE).expect("it isn't damaged");
        let count = file.read_all(buffer).expect("it can be read");
        fill_pattern(INTACT_SEED, 0, &mut wanted[..count]);
        assert!(count == INTACT_BYTES && buffer[..count] == wanted[..count]);
        let directory = Directory::open(BROKEN_DIRECTORY).expect("its parent isn't damaged");
        for _ in 0..2 {
            assert_eq!(directory.next_entry(), Err(Error::Corrupted));
        }
        assert_eq!(status(path!("{BROKEN_DIRECTORY}/x")), Err(Error::Corrupted));
        assert_eq!(status(BROKEN_FILE), Err(Error::Corrupted));
        assert_eq!(File::open_to_read(BROKEN_FILE), Err(Error::Corrupted));
    }

    fn write_failing_file(number: u32) {
        let buffer = map_buffer(FAILING_SYNC_BYTES);
        fill_pattern(number.into(), 0, buffer);
        File::create(path!("/failing-{number}"))
            .and_then(|file| file.write_all(buffer))
            .expect("changes stay in memory");
    }

    fn fail_to_sync(number: u32) {
        write_failing_file(number);
        let error = sync().expect_err("the disk fails");
        assert_eq!(error as i64, -i64::from(number), "{error:?}");
        let size = status(path!("/failing-{number}")).expect("the change is still there").size;
        assert_eq!(size, FAILING_SYNC_BYTES as u64);
    }

    /// The disk is reset, which may cost everything written before.
    fn sync_silent_disk() {
        const MOST_SYNCS: u32 = 20;
        let number = -(Error::WritesLost as i64) as u32;
        write_failing_file(number);
        user::log!("{SILENCE_WANTED}");
        // The host needs a moment.
        user::system::sleep(core::time::Duration::from_secs(1));
        assert_eq!(sync(), Err(Error::DiskFailed));
        user::log!("{ANSWERS_WANTED}");
        for _ in 0..MOST_SYNCS {
            match sync() {
                Ok(()) => return,
                Err(error) => assert!(matches!(error, Error::DiskFailed | Error::WritesLost)),
            }
        }
        panic!("the disk answers again, but nothing can be synced");
    }

    /// Random operations on a few files, which a model in memory follows.
    fn work(seed: u32) {
        const FILES: usize = 4;
        const STEPS: u32 = 150;
        const LONGEST: u64 = 40_000;
        let mut random = Random::new(seed.into());
        let (buffer, wanted) = (map_buffer(PIECE), map_buffer(PIECE));
        let mut sizes_and_seeds: [Option<(u64, u64)>; FILES] = [None; FILES];
        files::make_directory(path!("/work-{seed}")).expect("the name is free");
        for _ in 0..STEPS {
            let index = random.below(FILES as u64) as usize;
            let line = Line::format(format_args!("/work-{seed}/{index}"));
            let path = text(&line);
            match (random.below(8), sizes_and_seeds[index]) {
                (0..4, _) => {
                    let extent = Extent {
                        start: 0,
                        length: random.below(LONGEST),
                        seed: random.below(1000),
                    };
                    let file = File::create(path).expect("the file can be made");
                    write_pattern(&file, &extent, buffer).expect("there is room");
                    sizes_and_seeds[index] = Some((extent.length, extent.seed));
                }
                (4, Some(_)) => {
                    remove(path).expect("nobody has it open");
                    sizes_and_seeds[index] = None;
                }
                (5, Some(contents)) => {
                    let other = (index + 1) % FILES;
                    rename(path, path!("/work-{seed}/{other}")).expect("a file replaces a file");
                    sizes_and_seeds[index] = None;
                    sizes_and_seeds[other] = Some(contents);
                }
                (6, _) => sync().expect("the disk works"),
                (_, Some((size, seed))) => {
                    let file = File::open_to_read(path).expect("it is there");
                    let count = file.read_all(buffer).expect("it can be read");
                    fill_pattern(seed, 0, &mut wanted[..count]);
                    assert!(count as u64 == size && buffer[..count] == wanted[..count], "{path}");
                }
                (_, None) => assert_eq!(status(path), Err(Error::NotFound), "{path}"),
            }
        }
    }
}

user::host_main!();
