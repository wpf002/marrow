use core::ops::AddAssign;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Line feeds.
    pub lines: u64,
    /// Longest parts without white space.
    pub words: u64,
    pub bytes: u64,
    /// Whether a word goes on in the next piece.
    is_in_word: bool,
}

impl Counts {
    /// Adds the next piece of a text.
    pub fn add(&mut self, piece: &[u8]) {
        self.bytes += piece.len() as u64;
        for byte in piece {
            self.lines += u64::from(*byte == b'\n');
            let is_in_word = !byte.is_ascii_whitespace();
            self.words += u64::from(is_in_word && !self.is_in_word);
            self.is_in_word = is_in_word;
        }
    }
}

impl AddAssign for Counts {
    fn add_assign(&mut self, other: Self) {
        self.lines += other.lines;
        self.words += other.words;
        self.bytes += other.bytes;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_count_like_the_whole() {
        let text = b" one two\n\nthree\tfour";
        for split in 0..=text.len() {
            let mut counts = Counts::default();
            counts.add(&text[..split]);
            counts.add(&text[split..]);
            assert_eq!((counts.lines, counts.words, counts.bytes), (2, 4, 20), "{split}");
        }
        assert_eq!(Counts::default().words, 0);
    }
}
