//! Modes as people write them: `rwx` for the owner and then for all others, with `-` for what is
//! missing. An `s` in place of the first `x` is for programs that run as their owner.

use abi::Mode;
use alloc::string::String;

const LETTERS: [(char, Mode); 6] = [
    ('r', Mode::OWNER_READ),
    ('w', Mode::OWNER_WRITE),
    ('x', Mode::OWNER_RUN),
    ('r', Mode::OTHERS_READ),
    ('w', Mode::OTHERS_WRITE),
    ('x', Mode::OTHERS_RUN),
];
const RUNS_AS_OWNER: char = 's';
const MISSING: char = '-';

pub fn mode_text(mode: Mode) -> String {
    let letter = |(letter, bit): (char, Mode)| match bit {
        _ if !mode.contains(bit) => MISSING,
        Mode::OWNER_RUN if mode.contains(Mode::RUNS_AS_OWNER) => RUNS_AS_OWNER,
        _ => letter,
    };
    LETTERS.map(letter).iter().collect()
}

pub fn parse_mode(text: &str) -> Option<Mode> {
    let mut mode = Mode::from_bits(0)?;
    let mut given = text.chars();
    for (letter, bit) in LETTERS {
        mode = match given.next()? {
            MISSING => mode,
            RUNS_AS_OWNER if bit == Mode::OWNER_RUN => mode.with(bit).with(Mode::RUNS_AS_OWNER),
            found if found == letter => mode.with(bit),
            _ => return None,
        };
    }
    given.next().is_none().then_some(mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_are_written_and_read_the_same_way() {
        for (mode, text) in [
            (Mode::NEW_FILE, "rw-r--"),
            (Mode::PROGRAM, "rwxr-x"),
            (Mode::PRIVATE_DIRECTORY, "rwx---"),
            (Mode::PROGRAM.with(Mode::RUNS_AS_OWNER), "rwsr-x"),
            (Mode::PROGRAM.without(Mode::PROGRAM), "------"),
        ] {
            assert_eq!(mode_text(mode), text);
            assert_eq!(parse_mode(text), Some(mode));
        }
        for text in ["", "rw-r-", "rw-r---", "wr-r--", "rwxr-s", "755", "rw-r-é"] {
            assert_eq!(parse_mode(text), None, "{text}");
        }
    }
}
