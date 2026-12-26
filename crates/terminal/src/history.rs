//! Lines that the user typed before.

/// Enough for a few hundred commands.
const BYTES: usize = 8 * 1024;
const LINE_END: u8 = b'\n';

/// The latest lines that fit. Each is followed by [`LINE_END`].
pub struct History {
    bytes: [u8; BYTES],
    length: usize,
}

impl Default for History {
    fn default() -> Self {
        Self::new()
    }
}

impl History {
    pub const fn new() -> Self {
        Self { bytes: [0; BYTES], length: 0 }
    }

    /// Forgets everything.
    pub fn clear(&mut self) {
        self.length = 0;
    }

    /// Adds a line unless it is blank or the same as the one before. Drops the oldest ones if there
    /// is no room.
    pub fn add(&mut self, line: &[u8]) {
        let is_blank = line.iter().all(|&byte| byte == b' ');
        if is_blank || self.line(1) == Some(line) || line.len() >= BYTES {
            return;
        }
        while self.length + line.len() + 1 > BYTES {
            self.drop_oldest();
        }
        let end = self.length + line.len();
        self.bytes[self.length..end].copy_from_slice(line);
        self.bytes[end] = LINE_END;
        self.length = end + 1;
    }

    /// The line that was typed `age` lines ago, where 1 stands for the last one.
    pub fn line(&self, age: usize) -> Option<&[u8]> {
        let lines = self.bytes[..self.length].strip_suffix(&[LINE_END])?;
        lines.rsplit(|&byte| byte == LINE_END).nth(age.checked_sub(1)?)
    }

    fn drop_oldest(&mut self) {
        let end = self.bytes[..self.length].iter().position(|&byte| byte == LINE_END);
        let next = end.map_or(self.length, |end| end + 1);
        self.bytes.copy_within(next..self.length, 0);
        self.length -= next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LINE_BYTES;

    #[test]
    fn the_latest_line_comes_first() {
        let mut history = History::new();
        assert_eq!(history.line(1), None);
        for line in [&b"one"[..], b"two", b"two", b"", b"   ", b"one"] {
            history.add(line);
        }
        let lines = [1, 2, 3, 4].map(|age| history.line(age));
        assert_eq!(lines, [Some(&b"one"[..]), Some(b"two"), Some(b"one"), None]);
        assert_eq!(history.line(0), None);
    }

    #[test]
    fn old_lines_make_room_for_new_ones() {
        let mut history = History::new();
        let line = |number: usize| vec![b'a' + (number % 26) as u8; 1 + number * 37 % LINE_BYTES];
        for number in 0..500 {
            history.add(&line(number));
            assert_eq!(history.line(1), Some(&line(number)[..]));
        }
        let mut kept = 0;
        while let Some(found) = history.line(kept + 1) {
            assert_eq!(found, line(499 - kept));
            kept += 1;
        }
        let used: usize = (0..kept).map(|age| line(499 - age).len() + 1).sum();
        assert!(used <= BYTES && used + line(499 - kept).len() + 1 > BYTES, "{kept} lines");
        history.add(&[b'x'; BYTES]);
        assert_eq!(history.line(1), Some(&line(499)[..]), "it can never fit");
    }
}
