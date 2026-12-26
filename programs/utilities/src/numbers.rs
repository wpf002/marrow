//! Reads numbers that people write.

use core::time::Duration;

const NANOSECOND_DIGITS: usize = 9;

/// Seconds with up to any number of decimals. What is shorter than a nanosecond is dropped.
pub fn parse_seconds(text: &str) -> Option<Duration> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    let mut nanoseconds = 0;
    let mut digits = fraction.bytes();
    for _ in 0..NANOSECOND_DIGITS {
        nanoseconds = nanoseconds * 10 + digit(digits.next().unwrap_or(b'0'))?;
    }
    if !digits.all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let whole = if whole.is_empty() { 0 } else { parse_number(whole)? };
    Some(Duration::new(whole, nanoseconds))
}

/// Only digits, without a sign.
pub fn parse_number(text: &str) -> Option<u64> {
    if text.bytes().all(|byte| byte.is_ascii_digit()) { text.parse().ok() } else { None }
}

fn digit(byte: u8) -> Option<u32> {
    char::from(byte).to_digit(10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_take_fractions() {
        let nanoseconds = |text| parse_seconds(text).map(|duration| duration.as_nanos());
        assert_eq!(nanoseconds("2"), Some(2_000_000_000));
        assert_eq!(nanoseconds("0.25"), Some(250_000_000));
        assert_eq!(nanoseconds(".5"), Some(500_000_000));
        assert_eq!(nanoseconds("1."), Some(1_000_000_000));
        assert_eq!(nanoseconds("0.0000000019"), Some(1));
        for text in ["", ".", "-1", "+1", "1.-5", "1e3", "a", "1.5.2", "0.1234567890x"] {
            assert_eq!(nanoseconds(text), None, "{text:?}");
        }
        assert_eq!(nanoseconds("18446744073709551616"), None);
    }

    #[test]
    fn numbers_have_no_sign() {
        assert_eq!(parse_number("007"), Some(7));
        for text in ["", "+1", "-1", "1 ", "99999999999999999999"] {
            assert_eq!(parse_number(text), None, "{text:?}");
        }
    }
}
