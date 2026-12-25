//! What the disk drivers share: buffers for transfers, and requests from many threads that wait for
//! one device, which may fail or fall silent.

pub mod requests;
pub mod slot;
pub mod write_cache;

#[cfg(target_os = "none")]
pub mod device;
#[cfg(target_os = "none")]
pub mod queue;

use alloc::string::String;

/// Turns the padded text of a device into something that can go into the log.
pub fn printable_text(bytes: impl IntoIterator<Item = u8>) -> String {
    let is_printable = |byte: &u8| byte.is_ascii_graphic() || *byte == b' ';
    let text: String = bytes
        .into_iter()
        .take_while(|byte| *byte != 0)
        .map(|byte| if is_printable(&byte) { char::from(byte) } else { '?' })
        .collect();
    text.trim().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_trimmed_and_made_printable() {
        assert_eq!(printable_text(*b"  SN 1 \x1b[2J\xff  "), "SN 1 ?[2J?");
        assert_eq!(printable_text(*b"abc\0def"), "abc");
        assert_eq!(printable_text(*b"    "), "");
    }
}
