use core::fmt;

pub const ROW_BYTES: usize = 16;

/// Shows up to [`ROW_BYTES`] bytes after their position.
pub struct Row<'a> {
    pub position: u64,
    pub bytes: &'a [u8],
}

impl fmt::Display for Row<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:08x} ", self.position)?;
        for index in 0..ROW_BYTES {
            if index == ROW_BYTES / 2 {
                formatter.write_str(" ")?;
            }
            match self.bytes.get(index) {
                Some(byte) => write!(formatter, " {byte:02x}")?,
                None => formatter.write_str("   ")?,
            }
        }
        formatter.write_str("  |")?;
        for &byte in self.bytes {
            let is_visible = byte == b' ' || byte.is_ascii_graphic();
            write!(formatter, "{}", if is_visible { char::from(byte) } else { '.' })?;
        }
        formatter.write_str("|")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_line_up() {
        let full = Row { position: 0x1230, bytes: b"0123456789 a\n\x00\xff~" };
        assert_eq!(
            full.to_string(),
            "00001230  30 31 32 33 34 35 36 37  38 39 20 61 0a 00 ff 7e  |0123456789 a...~|"
        );
        let short = Row { position: 0, bytes: b"A" }.to_string();
        assert_eq!(short.find('|'), full.to_string().find('|'));
        assert!(short.starts_with("00000000  41    ") && short.ends_with("  |A|"));
    }
}
