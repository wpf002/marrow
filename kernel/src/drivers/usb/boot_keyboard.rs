//! The reports of keyboards in the boot protocol, which every USB keyboard has for simple hosts.

use crate::drivers::input::{KeyCode, KeySet};

/// Longer ones have extra bytes at the end that mean nothing here.
pub const REPORT_SIZE: usize = 8;
const FIRST_KEY: usize = 2;
const FIRST_MODIFIER: u8 = KeyCode::LeftControl as u8;
/// Usages from 1 to this one are errors, such as more keys held than the keyboard can tell apart.
const LAST_ERROR: u8 = 3;

/// Returns the keys that are down, or `None` if the report doesn't tell.
pub fn held_keys(report: &[u8]) -> Option<KeySet> {
    let report = report.get(..report.len().min(REPORT_SIZE)).filter(|it| it.len() > FIRST_KEY)?;
    let keys = &report[FIRST_KEY..];
    if keys.iter().any(|usage| (1..=LAST_ERROR).contains(usage)) {
        return None;
    }
    let modifiers =
        (0..u8::BITS as u8).filter(|bit| report[0] >> bit & 1 != 0).map(|bit| FIRST_MODIFIER + bit);
    Some(modifiers.chain(keys.iter().copied()).filter_map(KeyCode::from_usage).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(report: &[u8]) -> Option<Vec<KeyCode>> {
        held_keys(report).map(|keys| keys.iter().collect())
    }

    #[test]
    fn modifiers_and_keys_are_found_wherever_they_are() {
        let report = [0b1000_0010, 0xff, 0, 0x05, 0, 0x04, 0, 0x05];
        let expected = [KeyCode::A, KeyCode::B, KeyCode::LeftShift, KeyCode::RightSuper];
        assert_eq!(keys(&report), Some(expected.to_vec()));
        assert_eq!(keys(&[0; 8]), Some(vec![]));
    }

    #[test]
    fn reports_with_errors_or_too_few_bytes_say_nothing() {
        assert_eq!(keys(&[2, 0, 1, 1, 1, 1, 1, 1]), None);
        assert_eq!(keys(&[0, 0, 4, 3, 0, 0, 0, 0]), None);
        assert_eq!(keys(&[]), None);
        assert_eq!(keys(&[2, 0]), None);
    }

    #[test]
    fn other_lengths_and_unknown_keys_are_accepted() {
        assert_eq!(keys(&[0, 0, 4]), Some(vec![KeyCode::A]));
        assert_eq!(keys(&[0, 0, 4, 0, 0, 0, 0, 0, 5, 1]), Some(vec![KeyCode::A]));
        assert_eq!(keys(&[0, 0, 0xff, 0xa5, 0xe0, 0, 0, 0]), Some(vec![KeyCode::LeftControl]));
    }
}
