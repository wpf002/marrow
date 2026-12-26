//! The names of processes, which come from the names of files.

use abi::limits::{FILE_NAME_BYTES, NAME_BYTES};
use core::fmt;

/// Every byte is a letter, a digit or one of a few signs, so that a file with a strange name can't
/// make a line of the log look like another one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessName {
    bytes: [u8; NAME_BYTES],
    length: usize,
}

impl ProcessName {
    pub const EMPTY: Self = Self { bytes: [0; NAME_BYTES], length: 0 };

    /// Cuts off what doesn't fit, and replaces all other characters.
    pub fn new(name: &[u8]) -> Self {
        const REPLACEMENT: u8 = b'?';
        let is_allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.+".contains(&byte);
        let mut result = Self::EMPTY;
        for (target, &byte) in result.bytes.iter_mut().zip(name) {
            *target = if is_allowed(byte) { byte } else { REPLACEMENT };
        }
        result.length = name.len().min(NAME_BYTES);
        result
    }
}

impl fmt::Display for ProcessName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.bytes[..self.length].iter().try_for_each(|&byte| write!(formatter, "{}", byte as char))
    }
}

/// The last part of the path of an executable, as it is.
#[derive(Clone, Copy)]
pub struct FileName {
    bytes: [u8; FILE_NAME_BYTES],
    length: usize,
}

impl FileName {
    /// `name` comes from a path or the kernel image, so it is never too long.
    pub fn new(name: &str) -> Self {
        let mut bytes = [0; FILE_NAME_BYTES];
        bytes[..name.len()].copy_from_slice(name.as_bytes());
        Self { bytes, length: name.len() }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_cut_and_can_not_imitate_the_log() {
        let shown = |name: &str| ProcessName::new(name.as_bytes()).to_string();
        assert_eq!(shown(""), "");
        assert_eq!(shown("sh-2.0_a+"), "sh-2.0_a+");
        assert_eq!(shown("a) killed: b\n"), "a??killed??b?");
        assert_eq!(shown("h\u{e9}"), "h??");
        assert_eq!(shown(&"n".repeat(NAME_BYTES)), "n".repeat(NAME_BYTES));
        assert_eq!(shown(&format!("{}\u{e9}", "n".repeat(NAME_BYTES - 1))).len(), NAME_BYTES);
        assert_eq!(shown(&"n".repeat(112)), "n".repeat(NAME_BYTES));
    }
}
