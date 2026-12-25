//! Formats text without a heap.

use abi::limits;
use core::fmt::{self, Write};

/// Text for one log call.
pub struct Line {
    bytes: [u8; limits::LOG_BYTES],
    length: usize,
}

impl Line {
    /// Drops what doesn't fit.
    pub fn format(arguments: fmt::Arguments) -> Self {
        let mut line = Self { bytes: [0; limits::LOG_BYTES], length: 0 };
        // Fails if the text was cut off, which is fine for a log.
        let _ = line.write_fmt(arguments);
        line
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
}

impl Write for Line {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let free = &mut self.bytes[self.length..];
        let count = text.len().min(free.len());
        free[..count].copy_from_slice(&text.as_bytes()[..count]);
        self.length += count;
        if count == text.len() { Ok(()) } else { Err(fmt::Error) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_keeps_what_fits() {
        assert_eq!(Line::format(format_args!("{}-{}", 1, "two")).as_bytes(), b"1-two");
        let long = "x".repeat(limits::LOG_BYTES);
        assert_eq!(Line::format(format_args!("{long}")).as_bytes(), long.as_bytes());
        let cut = Line::format(format_args!("ab{long}cd"));
        assert_eq!(cut.as_bytes(), format!("ab{}", &long[2..]).as_bytes());
    }
}
