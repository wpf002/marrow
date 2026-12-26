//! Which names and passwords an account can have.

pub const LONGEST_NAME: usize = 32;
pub const SHORTEST_PASSWORD: usize = 8;
pub const LONGEST_PASSWORD: usize = 128;

/// A name is also that of a directory, so it has nothing in it that means something in a path.
pub fn is_name(text: &str) -> bool {
    let is_allowed = |byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_');
    text.len() <= LONGEST_NAME
        && text.starts_with(|first: char| first.is_ascii_lowercase())
        && text.bytes().all(is_allowed)
}

/// Every keyboard can type printable ASCII.
pub fn is_password(bytes: &[u8]) -> bool {
    (SHORTEST_PASSWORD..=LONGEST_PASSWORD).contains(&bytes.len())
        && bytes.iter().all(|byte| matches!(byte, b' '..=b'~'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_in_paths_and_files() {
        for name in ["a", "ada", "bo-2", "x_y", "abcdefghijklmnopqrstuvwxyz012345"] {
            assert!(is_name(name), "{name}");
        }
        let too_long = "a".repeat(LONGEST_NAME + 1);
        for name in ["", "2bo", "-a", "Ada", "a b", "a/b", "..", "a.b", "a\n", "\u{e4}", &too_long]
        {
            assert!(!is_name(name), "{name:?}");
        }
    }

    #[test]
    fn passwords_have_a_length_and_can_be_typed() {
        assert!(is_password(&[b' '; SHORTEST_PASSWORD]));
        assert!(is_password(&[b'~'; LONGEST_PASSWORD]));
        assert!(!is_password(&[b'a'; SHORTEST_PASSWORD - 1]));
        assert!(!is_password(&[b'a'; LONGEST_PASSWORD + 1]));
        for byte in [0, b'\n', 0x1f, 0x7f, 0x80, 0xff] {
            assert!(!is_password(&[b'a', b'a', b'a', b'a', b'a', b'a', b'a', b'a', byte]));
        }
    }
}
