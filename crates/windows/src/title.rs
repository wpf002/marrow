//! The title of a window.

/// The longest title. A longer one is cut off by the program that sends it.
pub const TITLE_BYTES: usize = 64;

/// Printable ASCII.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Title {
    bytes: [u8; TITLE_BYTES],
    length: u8,
}

impl Title {
    pub const EMPTY: Self = Self { bytes: [0; TITLE_BYTES], length: 0 };

    /// Replaces what isn't printable ASCII by `?` and cuts off what is too long.
    pub fn new(text: &str) -> Self {
        let mut title = Self::EMPTY;
        for (target, character) in title.bytes.iter_mut().zip(text.chars()) {
            *target = if matches!(character, ' '..='~') { character as u8 } else { b'?' };
            title.length += 1;
        }
        title
    }

    /// `None` if it is too long or has other characters.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let is_printable = bytes.iter().all(|byte| matches!(byte, b' '..=b'~'));
        let text = core::str::from_utf8(bytes).ok()?;
        (is_printable && bytes.len() <= TITLE_BYTES).then(|| Self::new(text))
    }

    pub fn as_str(&self) -> &str {
        let bytes = self.bytes.get(..self.length.into()).unwrap_or_default();
        core::str::from_utf8(bytes).unwrap_or_default()
    }
}

impl core::fmt::Debug for Title {
    fn fmt(&self, formatter: &mut core::fmt::Formatter) -> core::fmt::Result {
        self.as_str().fmt(formatter)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_short_printable_titles_exist() {
        assert_eq!(Title::new("a\n\u{e9}b").as_str(), "a??b");
        assert_eq!(Title::new(&"x".repeat(200)).as_str(), "x".repeat(TITLE_BYTES));
        assert_eq!(Title::from_bytes(b"Files"), Some(Title::new("Files")));
        assert_eq!(Title::from_bytes(b"").map(|title| title.as_str().len()), Some(0));
        assert_eq!(Title::from_bytes(b"a\x1b"), None);
        assert_eq!(Title::from_bytes(b"\xff"), None);
        assert_eq!(Title::from_bytes(&[b'x'; TITLE_BYTES + 1]), None);
    }
}
