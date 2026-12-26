/// Whether the text is anywhere in the line. An empty one is in every line.
pub fn contains(line: &[u8], text: &[u8], ignores_case: bool) -> bool {
    if text.is_empty() {
        return true;
    }
    line.windows(text.len())
        .any(|part| if ignores_case { part.eq_ignore_ascii_case(text) } else { part == text })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_are_found_anywhere() {
        for (line, text, exactly, roughly) in [
            ("hello world", "o w", true, true),
            ("hello", "hello", true, true),
            ("hello", "Hell", false, true),
            ("hello", "hello!", false, false),
            ("aab", "ab", true, true),
            ("", "", true, true),
            ("", "a", false, false),
            ("a[z", "A{Z", false, false),
        ] {
            assert_eq!(contains(line.as_bytes(), text.as_bytes(), false), exactly, "{line}");
            assert_eq!(contains(line.as_bytes(), text.as_bytes(), true), roughly, "{line}");
        }
    }
}
