//! Rectangles that can lie partly or wholly outside the screen.

/// An area of pixels. It never reaches past the largest `i32`, so its edges can always be computed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rectangle {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Rectangle {
    pub const EMPTY: Self = Self { x: 0, y: 0, width: 0, height: 0 };

    /// A negative size counts as none, and what would lie past the largest coordinate is cut off.
    pub fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        let width = width.max(0).min(i32::MAX.saturating_sub(x));
        let height = height.max(0).min(i32::MAX.saturating_sub(y));
        Self { x, y, width, height }
    }

    /// The area between two corners, the second of which is outside.
    fn between(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self::new(left, top, right.saturating_sub(left), bottom.saturating_sub(top))
    }

    pub const fn x(self) -> i32 {
        self.x
    }

    pub const fn y(self) -> i32 {
        self.y
    }

    pub const fn width(self) -> i32 {
        self.width
    }

    pub const fn height(self) -> i32 {
        self.height
    }

    /// The first column to the right of it.
    pub const fn right(self) -> i32 {
        self.x + self.width
    }

    /// The first row below it.
    pub const fn bottom(self) -> i32 {
        self.y + self.height
    }

    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub const fn area(self) -> i64 {
        self.width as i64 * self.height as i64
    }

    pub const fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    /// Whether every pixel of `other` is in this one.
    pub fn covers(self, other: Self) -> bool {
        other.is_empty() || self.intersection(other) == other
    }

    pub fn intersection(self, other: Self) -> Self {
        let common = Self::between(
            self.x.max(other.x),
            self.y.max(other.y),
            self.right().min(other.right()),
            self.bottom().min(other.bottom()),
        );
        if common.is_empty() { Self::EMPTY } else { common }
    }

    /// The smallest rectangle around both.
    pub fn joined(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        Self::between(
            self.x.min(other.x),
            self.y.min(other.y),
            self.right().max(other.right()),
            self.bottom().max(other.bottom()),
        )
    }

    pub fn moved(self, right: i32, down: i32) -> Self {
        let (x, y) = (self.x.saturating_add(right), self.y.saturating_add(down));
        Self::new(x, y, self.width, self.height)
    }

    /// Smaller by `amount` on each side, or larger if that is negative.
    pub fn inset(self, amount: i32) -> Self {
        Self::between(
            self.x.saturating_add(amount),
            self.y.saturating_add(amount),
            self.right().saturating_sub(amount),
            self.bottom().saturating_sub(amount),
        )
    }

    /// The first `height` rows and what is left below them.
    pub fn split_top(self, height: i32) -> (Self, Self) {
        let height = height.clamp(0, self.height);
        (
            Self::new(self.x, self.y, self.width, height),
            Self::new(self.x, self.y + height, self.width, self.height - height),
        )
    }

    /// What is above the last `height` rows, and those.
    pub fn split_bottom(self, height: i32) -> (Self, Self) {
        self.split_top(self.height - height.clamp(0, self.height))
    }

    /// The first `width` columns and what is left beside them.
    pub fn split_left(self, width: i32) -> (Self, Self) {
        let width = width.clamp(0, self.width);
        (
            Self::new(self.x, self.y, width, self.height),
            Self::new(self.x + width, self.y, self.width - width, self.height),
        )
    }

    /// What is before the last `width` columns, and those.
    pub fn split_right(self, width: i32) -> (Self, Self) {
        self.split_left(self.width - width.clamp(0, self.width))
    }

    /// A rectangle of that size in the middle of this one.
    pub fn centered(self, width: i32, height: i32) -> Self {
        let x = self.x.saturating_add((self.width.saturating_sub(width)) / 2);
        let y = self.y.saturating_add((self.height.saturating_sub(height)) / 2);
        Self::new(x, y, width, height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXTREMES: [i32; 7] = [i32::MIN, i32::MIN + 1, -1, 0, 1, i32::MAX - 1, i32::MAX];

    #[test]
    fn no_values_overflow() {
        for x in EXTREMES {
            for width in EXTREMES {
                let first = Rectangle::new(x, width, width, x);
                assert!(first.right() >= first.x() && first.bottom() >= first.y());
                for other in EXTREMES {
                    let second = Rectangle::new(other, x, width, other);
                    let common = first.intersection(second);
                    assert!(first.covers(common) && second.covers(common));
                    let _ = (first.joined(second), first.moved(other, x), first.inset(other));
                    let _ = (first.split_right(other), first.split_bottom(other));
                    let _ = first.centered(other, width);
                }
            }
        }
    }

    #[test]
    fn intersection_and_join() {
        let first = Rectangle::new(0, 0, 10, 10);
        let second = Rectangle::new(5, -5, 10, 10);
        assert_eq!(first.intersection(second), Rectangle::new(5, 0, 5, 5));
        assert_eq!(first.joined(second), Rectangle::new(0, -5, 15, 15));
        assert_eq!(first.intersection(Rectangle::new(10, 0, 5, 5)), Rectangle::EMPTY);
        assert_eq!(first.joined(Rectangle::EMPTY), first);
        assert!(first.covers(Rectangle::new(9, 9, 1, 1)));
        assert!(!first.covers(Rectangle::new(9, 9, 2, 1)));
        assert!(first.contains(9, 9) && !first.contains(10, 9) && !first.contains(-1, 0));
    }

    #[test]
    fn splits_give_both_parts() {
        let all = Rectangle::new(1, 2, 10, 20);
        assert_eq!(all.split_top(5), (Rectangle::new(1, 2, 10, 5), Rectangle::new(1, 7, 10, 15)));
        assert_eq!(all.split_right(3), (Rectangle::new(1, 2, 7, 20), Rectangle::new(8, 2, 3, 20)));
        assert_eq!(all.split_left(50).1.width(), 0);
        assert_eq!(all.centered(4, 10), Rectangle::new(4, 7, 4, 10));
    }
}
