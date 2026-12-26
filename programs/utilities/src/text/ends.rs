use super::OutOfMemory;
use alloc::collections::VecDeque;

/// Lets the first lines of a text through.
pub struct FirstLines {
    left: u64,
}

impl FirstLines {
    pub fn new(count: u64) -> Self {
        Self { left: count }
    }

    /// The part of the next piece that belongs to them.
    pub fn take<'a>(&mut self, piece: &'a [u8]) -> &'a [u8] {
        let mut end = 0;
        while self.left > 0 && end < piece.len() {
            match piece[end..].iter().position(|&byte| byte == b'\n') {
                Some(length) => {
                    end += length + 1;
                    self.left -= 1;
                }
                None => end = piece.len(),
            }
        }
        &piece[..end]
    }

    pub fn is_done(&self) -> bool {
        self.left == 0
    }
}

/// Keeps the last lines of a text and nothing before them.
pub struct LastLines {
    count: u64,
    /// Line feeds in `bytes`.
    ended: u64,
    bytes: VecDeque<u8>,
}

impl LastLines {
    pub fn new(count: u64) -> Self {
        Self { count, ended: 0, bytes: VecDeque::new() }
    }

    pub fn add(&mut self, piece: &[u8]) -> Result<(), OutOfMemory> {
        for part in piece.split_inclusive(|&byte| byte == b'\n') {
            // A part belongs to a new line if the last one has ended.
            let starts_line = self.bytes.back().is_none_or(|&last| last == b'\n');
            if starts_line && self.ended >= self.count {
                self.drop_first();
            }
            if self.count == 0 {
                return Ok(());
            }
            self.bytes.try_reserve(part.len()).map_err(|_| OutOfMemory)?;
            self.bytes.extend(part);
            self.ended += u64::from(part.ends_with(b"\n"));
        }
        Ok(())
    }

    fn drop_first(&mut self) {
        if let Some(end) = self.bytes.iter().position(|&byte| byte == b'\n') {
            self.bytes.drain(..=end);
            self.ended -= 1;
        }
    }

    /// They can be in two parts.
    pub fn parts(&self) -> [&[u8]; 2] {
        self.bytes.as_slices().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXTS: [&[u8]; 5] = [b"", b"\n", b"a\nbc\n\nd\n", b"a\nbc\n\nd", b"long line"];

    #[test]
    fn both_ends_are_right_however_the_text_is_split() {
        for text in TEXTS {
            let lines: Vec<&[u8]> = text.split_inclusive(|&byte| byte == b'\n').collect();
            for count in 0..6 {
                for size in 1..=text.len().max(1) {
                    let (mut first, mut last) = (FirstLines::new(count), LastLines::new(count));
                    let mut start = Vec::new();
                    for piece in text.chunks(size) {
                        start.extend_from_slice(first.take(piece));
                        last.add(piece).unwrap();
                    }
                    let kept = lines.len().min(count as usize);
                    assert_eq!(start, lines[..kept].concat());
                    assert_eq!(last.parts().concat(), lines[lines.len() - kept..].concat());
                }
            }
        }
    }

    #[test]
    fn the_first_lines_end_with_the_last_of_them() {
        let mut lines = FirstLines::new(1);
        assert_eq!((lines.take(b"ab"), lines.is_done()), (&b"ab"[..], false));
        assert_eq!((lines.take(b"c\nd"), lines.is_done()), (&b"c\n"[..], true));
        assert_eq!(lines.take(b"e\n"), b"");
    }
}
