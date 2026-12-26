//! How large fonts and distances are on a screen.

/// Rows from which everything is doubled.
const DOUBLED_FROM: u32 = 1400;
/// Rows from which everything is tripled.
const TRIPLED_FROM: u32 = 2800;

/// The number of screen pixels for one pixel of a glyph or distance, from 1 to 3.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scale(u8);

impl Scale {
    pub const ONE: Self = Self(1);

    pub const fn for_rows(rows: u32) -> Self {
        match rows {
            0..DOUBLED_FROM => Self(1),
            DOUBLED_FROM..TRIPLED_FROM => Self(2),
            _ => Self(3),
        }
    }

    /// `None` for one that no screen has.
    pub const fn from_number(number: u8) -> Option<Self> {
        if matches!(number, 1..=3) { Some(Self(number)) } else { None }
    }

    pub const fn number(self) -> u8 {
        self.0
    }

    /// Screen pixels for `distance`.
    pub const fn of(self, distance: i32) -> i32 {
        distance.saturating_mul(self.0 as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grows_with_the_rows() {
        let cases = [(600, 1), (1399, 1), (1400, 2), (2799, 2), (2800, 3), (u32::MAX, 3)];
        for (rows, number) in cases {
            assert_eq!(Scale::for_rows(rows).number(), number, "{rows}");
        }
        assert_eq!(Scale::from_number(0), None);
        assert_eq!(Scale::from_number(4), None);
        assert_eq!(Scale::from_number(3), Some(Scale::for_rows(3000)));
    }
}
