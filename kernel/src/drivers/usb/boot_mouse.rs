//! The reports of mice in the boot protocol, which every USB mouse has for simple hosts.

use crate::drivers::input::MouseReport;

/// Longer ones have extra bytes at the end that mean nothing here.
pub const REPORT_SIZE: usize = 4;

/// Returns `None` if the report is too short. The protocol leaves the fourth byte to the maker, and
/// mice with a wheel have it there.
pub fn read_report(report: &[u8]) -> Option<MouseReport> {
    let (&[buttons, right, down], rest) = report.split_first_chunk()?;
    let steps_away = rest.first().map_or(0, |byte| byte.cast_signed());
    Some(MouseReport {
        buttons,
        right: right.cast_signed().into(),
        down: down.cast_signed().into(),
        wheel: -i32::from(steps_away),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn movements_have_a_sign_and_the_wheel_is_optional() {
        let expected = MouseReport { buttons: 2, right: 127, down: -128, wheel: 0 };
        assert_eq!(read_report(&[2, 127, 128]), Some(expected));
        let turned = MouseReport { wheel: 128, ..expected };
        assert_eq!(read_report(&[2, 127, 128, 128, 9]), Some(turned));
        assert_eq!(read_report(&[1, 2]), None);
        assert_eq!(read_report(&[]), None);
    }
}
