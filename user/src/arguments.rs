//! The argument block: the current directory, the name of the program and its arguments, each
//! followed by a zero byte.

use abi::{Error, limits::ARGUMENT_BYTES};
use alloc::vec::Vec;

#[derive(Debug, PartialEq, Eq)]
pub struct Arguments<'a> {
    pub current_directory: &'a str,
    /// What the program was called by.
    pub name: &'a str,
    pub rest: Vec<&'a str>,
}

impl<'a> Arguments<'a> {
    /// `None` if the block isn't as described above.
    pub fn parse(block: &'a [u8]) -> Option<Self> {
        let text = str::from_utf8(block).ok()?.strip_suffix('\0')?;
        let mut strings = text.split('\0');
        let current_directory = strings.next().filter(|path| path.starts_with('/'))?;
        let name = strings.next()?;
        Some(Self { current_directory, name, rest: strings.collect() })
    }
}

/// Makes the block for a program.
pub fn encode<'a>(
    current_directory: &'a str,
    name: &'a str,
    arguments: impl Iterator<Item = &'a str>,
) -> Result<Vec<u8>, Error> {
    let mut block = Vec::new();
    for string in [current_directory, name].into_iter().chain(arguments) {
        if string.contains('\0') {
            return Err(Error::InvalidArgument);
        }
        if block.len() + string.len() + 1 > ARGUMENT_BYTES {
            return Err(Error::TooLong);
        }
        block.extend_from_slice(string.as_bytes());
        block.push(0);
    }
    Ok(block)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_gives_back_what_it_was_made_of() {
        for arguments in [&[][..], &[""], &["a", "", "b c\n", "é"]] {
            let block = encode("/home", "cat", arguments.iter().copied()).unwrap();
            let expected =
                Arguments { current_directory: "/home", name: "cat", rest: arguments.to_vec() };
            assert_eq!(Arguments::parse(&block), Some(expected));
        }
    }

    #[test]
    fn other_blocks_are_refused() {
        for block in [&b""[..], b"\0", b"/\0", b"/\0a", b"home\0cat\0", b"/\0\xff\0"] {
            assert_eq!(Arguments::parse(block), None, "{block:?}");
        }
        assert!(Arguments::parse(b"/\0a\0").is_some());
    }

    #[test]
    fn what_does_not_fit_is_refused() {
        let fits = "x".repeat(ARGUMENT_BYTES - "/\0a\0\0".len());
        assert_eq!(encode("/", "a", [&fits[..]].into_iter()).unwrap().len(), ARGUMENT_BYTES);
        assert_eq!(encode("/", "a", [&fits[..], ""].into_iter()), Err(Error::TooLong));
        assert_eq!(encode("/", "a", ["b\0c"].into_iter()), Err(Error::InvalidArgument));
    }
}
