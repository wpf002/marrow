use super::OutOfMemory;
use alloc::vec::Vec;
use core::cmp::Ordering;

#[derive(Clone, Copy, Debug, Default)]
pub struct Order {
    /// By the numbers at the start of the lines.
    pub is_numeric: bool,
    pub is_reversed: bool,
    /// Shows only the first of several equal lines.
    pub is_unique: bool,
}

/// Collects lines and sorts them. Uses little more memory than their text.
#[derive(Default)]
pub struct SortedLines {
    text: Vec<u8>,
    /// Where each line starts and ends, without its line feed.
    lines: Vec<(usize, usize)>,
}

impl SortedLines {
    /// Makes room for that much more text, if there is any.
    pub fn reserve(&mut self, byte_count: usize) -> Result<(), OutOfMemory> {
        self.text.try_reserve_exact(byte_count).map_err(|_| OutOfMemory)
    }

    pub fn text(&mut self) -> &mut Vec<u8> {
        &mut self.text
    }

    /// Makes a line of everything that was added to the text since the last one.
    pub fn end_line(&mut self, start: usize) -> Result<(), OutOfMemory> {
        let end = self.text.len() - usize::from(self.text[start..].ends_with(b"\n"));
        self.lines.try_reserve(1).map_err(|_| OutOfMemory)?;
        self.lines.push((start, end));
        Ok(())
    }

    pub fn sort(&mut self, order: Order) {
        let text = &self.text;
        let compare = |first: &(usize, usize), second: &(usize, usize)| {
            let ordering = compare(&text[first.0..first.1], &text[second.0..second.1], order);
            if order.is_reversed { ordering.reverse() } else { ordering }
        };
        // Sorting in place needs no memory. Equal lines keep their order through their positions.
        self.lines.sort_unstable_by(|first, second| compare(first, second).then(first.cmp(second)));
        if order.is_unique {
            self.lines.dedup_by(|second, first| compare(first, second).is_eq());
        }
    }

    pub fn lines(&self) -> impl Iterator<Item = &[u8]> {
        self.lines.iter().map(|&(start, end)| &self.text[start..end])
    }
}

fn compare(first: &[u8], second: &[u8], order: Order) -> Ordering {
    if !order.is_numeric {
        return first.cmp(second);
    }
    let numbers = Number::at_start_of(first).compare(&Number::at_start_of(second));
    // Equal numbers make equal lines only if doubles are dropped.
    if order.is_unique { numbers } else { numbers.then_with(|| first.cmp(second)) }
}

/// A decimal number of any length. Text without one counts as zero.
struct Number<'a> {
    is_negative: bool,
    /// Without zeros at the start.
    whole: &'a [u8],
    /// Without zeros at the end.
    fraction: &'a [u8],
}

impl<'a> Number<'a> {
    fn at_start_of(line: &'a [u8]) -> Self {
        let line = line.trim_ascii_start();
        let unsigned = line.strip_prefix(b"-");
        let (whole, rest) = split_digits(unsigned.unwrap_or(line));
        let fraction = rest.strip_prefix(b".").map_or(&b""[..], |rest| split_digits(rest).0);
        let zeros = whole.iter().take_while(|&&digit| digit == b'0').count();
        let end = fraction.iter().rposition(|&digit| digit != b'0').map_or(0, |last| last + 1);
        let (whole, fraction) = (&whole[zeros..], &fraction[..end]);
        let is_zero = whole.is_empty() && fraction.is_empty();
        Self { is_negative: unsigned.is_some() && !is_zero, whole, fraction }
    }

    fn compare(&self, other: &Self) -> Ordering {
        let sizes = (self.whole.len(), self.whole, self.fraction).cmp(&(
            other.whole.len(),
            other.whole,
            other.fraction,
        ));
        match (self.is_negative, other.is_negative) {
            (false, false) => sizes,
            (true, true) => sizes.reverse(),
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
        }
    }
}

fn split_digits(text: &[u8]) -> (&[u8], &[u8]) {
    text.split_at(text.iter().take_while(|byte| byte.is_ascii_digit()).count())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(text: &str, order: Order) -> String {
        let mut lines = SortedLines::default();
        for line in text.split(',') {
            let start = lines.text().len();
            lines.text().extend_from_slice(line.as_bytes());
            lines.text().push(b'\n');
            lines.end_line(start).unwrap();
        }
        lines.sort(order);
        let lines: Vec<&str> = lines.lines().map(|line| str::from_utf8(line).unwrap()).collect();
        lines.join(",")
    }

    #[test]
    fn lines_are_sorted_by_their_bytes() {
        let order = Order::default();
        assert_eq!(sorted("b,a,B,,ab,10,9", order), ",10,9,B,a,ab,b");
        assert_eq!(sorted("a,b,a", Order { is_reversed: true, ..order }), "b,a,a");
        assert_eq!(sorted("b,a,b,a", Order { is_unique: true, ..order }), "a,b");
    }

    #[test]
    fn numbers_of_any_length_are_compared() {
        let order = Order { is_numeric: true, ..Order::default() };
        assert_eq!(sorted("10,9,-1,x,-10,1.5,1.25,007 b", order), "-10,-1,x,1.25,1.5,007 b,9,10");
        let long = "99999999999999999999999,100000000000000000000000";
        assert_eq!(sorted(long, order), long);
        assert_eq!(sorted("1 b,1 a,01", order), "01,1 a,1 b");
        assert_eq!(sorted("1 b,1.0,2,-0,0", Order { is_unique: true, ..order }), "-0,1 b,2");
        let reversed = Order { is_reversed: true, ..order };
        assert_eq!(sorted("1,3,2", reversed), "3,2,1");
    }
}
