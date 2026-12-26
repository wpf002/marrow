/// A sequence number. It wraps, so one lies before another if it is less than half the circle away.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Sequence(pub u32);

impl Sequence {
    pub fn after(self, count: u32) -> Self {
        Self(self.0.wrapping_add(count))
    }

    pub fn previous(self) -> Self {
        Self(self.0.wrapping_sub(1))
    }

    /// How far this one is past `start`.
    pub fn distance_from(self, start: Self) -> u32 {
        self.0.wrapping_sub(start.0)
    }

    pub fn is_before(self, other: Self) -> bool {
        self.distance_from(other) > i32::MAX as u32
    }

    pub fn is_after(self, other: Self) -> bool {
        other.is_before(self)
    }

    pub fn max(self, other: Self) -> Self {
        if self.is_before(other) { other } else { self }
    }
}
