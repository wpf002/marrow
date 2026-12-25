//! Rewrites files in rounds. However the power is cut, each file must be entirely of one round, and
//! nothing older than the last sync that succeeded.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use abi::Error;
    use user::files::{File, rename, status, sync};
    use user::testing::map_buffer;
    use user::text::Line;
    use usertests::files::fill_pattern;
    use usertests::files::rounds::{CHECK, FOUND_PREFIX, RUN, SAFE_PREFIX};

    user::entry_point!(main);

    const FILES: u64 = 8;
    const PIECE: usize = 100_003;
    /// Each file starts with the number of its round.
    const HEADER: usize = size_of::<u64>();

    fn main(argument: u64) -> i32 {
        assert!(matches!(argument, RUN | CHECK), "unknown argument {argument}");
        let (buffer, wanted) = (map_buffer(PIECE), map_buffer(PIECE));
        let mut last = u64::MAX;
        let mut first = 0;
        for number in 0..FILES {
            let round = find_round(number, buffer, wanted);
            if number == 0 {
                first = round;
            }
            // They are written in this order, and no later change may survive an earlier one.
            assert!(round <= last && first - round <= 1, "file {number} is of round {round}");
            last = round;
        }
        user::log!("{FOUND_PREFIX}{first} {last}");
        if argument == RUN {
            for round in last + 1.. {
                for number in 0..FILES {
                    write_file(round, number, buffer);
                }
                sync().expect("the disk works");
                user::log!("{SAFE_PREFIX}{round}");
            }
        }
        0
    }

    /// Now and then more than the kernel keeps in memory, so it commits in the middle.
    fn size(round: u64, number: u64) -> u64 {
        const LARGE: u64 = 4 << 20;
        let size = HEADER as u64 + (round * 7919 + number * 104_729) % 200_000;
        if (round + number).is_multiple_of(24) { size + LARGE } else { size }
    }

    fn seed(round: u64, number: u64) -> u64 {
        round << 8 | number
    }

    fn write_file(round: u64, number: u64, buffer: &mut [u8]) {
        let file = File::create("/round-new").expect("the file can be made");
        let size = size(round, number);
        let mut offset = 0;
        while offset < size {
            let count = buffer.len().min((size - offset) as usize);
            fill_pattern(seed(round, number), offset, &mut buffer[..count]);
            if offset == 0 {
                buffer[..HEADER].copy_from_slice(&round.to_le_bytes());
            }
            file.write_all(&buffer[..count]).expect("there is room");
            offset += count as u64;
        }
        drop(file);
        let path = Line::format(format_args!("/round-{number}"));
        rename("/round-new", text(&path)).expect("nobody has either of them open");
    }

    fn text(line: &Line) -> &str {
        str::from_utf8(line.as_bytes()).expect("formatted text is UTF-8")
    }

    /// Returns the round of a file after comparing every byte. 0 if there is no file yet.
    fn find_round(number: u64, buffer: &mut [u8], wanted: &mut [u8]) -> u64 {
        let path = Line::format(format_args!("/round-{number}"));
        let path = text(&path);
        let size_found = match status(path) {
            Ok(status) => status.size,
            Err(error) => {
                assert_eq!(error, Error::NotFound, "{path}");
                return 0;
            }
        };
        let file = File::open_to_read(path).expect("it is there");
        let mut round = 0;
        let mut offset = 0;
        loop {
            let count = file.read_all(buffer).expect("it can be read");
            if offset == 0 {
                assert!(count >= HEADER, "{path} has only {count} bytes");
                round = u64::from_le_bytes(buffer[..HEADER].try_into().expect("eight bytes"));
                assert_eq!(size_found, size(round, number), "the size of {path}, round {round}");
            }
            fill_pattern(seed(round, number), offset, &mut wanted[..count]);
            if offset == 0 {
                wanted[..HEADER].copy_from_slice(&round.to_le_bytes());
            }
            assert!(buffer[..count] == wanted[..count], "{path}, round {round}, after {offset}");
            offset += count as u64;
            if count < buffer.len() {
                break;
            }
        }
        assert_eq!(offset, size_found, "{path}");
        round
    }
}

user::host_main!();
