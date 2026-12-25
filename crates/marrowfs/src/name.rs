use crate::{Kind, NAME_BYTES, NameError, NodeId};

/// A name that a directory can hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Name<'a>(&'a str);

impl<'a> Name<'a> {
    pub fn new(text: &'a str) -> Result<Self, NameError> {
        if text.len() > NAME_BYTES {
            return Err(NameError::TooLong);
        }
        let is_reserved = matches!(text, "" | "." | "..");
        if is_reserved || text.chars().any(|character| character == '/' || character.is_control()) {
            return Err(NameError::Invalid);
        }
        Ok(Self(text))
    }

    pub const fn as_str(&self) -> &'a str {
        self.0
    }
}

/// A used entry of a directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub node: NodeId,
    pub kind: Kind,
    name_length: usize,
    name: [u8; NAME_BYTES],
}

impl Entry {
    pub(crate) fn new(name: Name, node: NodeId, kind: Kind) -> Self {
        let text = name.as_str().as_bytes();
        let mut bytes = [0; NAME_BYTES];
        bytes[..text.len()].copy_from_slice(text);
        Self { node, kind, name_length: text.len(), name: bytes }
    }

    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_length]).expect("entries are made from a Name")
    }

    /// The name, filled up with zeros. No name contains a zero, so two are equal only if the names
    /// are.
    pub(crate) const fn padded_name(&self) -> &[u8; NAME_BYTES] {
        &self.name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_mean_something_else_in_a_path_are_refused() {
        for text in ["", ".", "..", "a/b", "/", "a\0", "tab\t", "\u{7f}", "\u{85}"] {
            assert_eq!(Name::new(text), Err(NameError::Invalid), "{text:?}");
        }
        for text in ["...", ".a", "a b", "ä€😀", "\\"] {
            assert_eq!(Name::new(text).map(|name| name.0), Ok(text));
        }
    }

    #[test]
    fn the_length_counts_bytes() {
        let longest = "ä".repeat(NAME_BYTES / 2);
        assert!(Name::new(&longest).is_ok());
        assert_eq!(Name::new(&(longest + "a")), Err(NameError::TooLong));
    }
}
