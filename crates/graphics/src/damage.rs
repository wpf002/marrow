//! The parts of a picture that have to be drawn again.

use crate::Rectangle;

/// As many as the call that shows them takes at once.
const CAPACITY: usize = 32;

/// Rectangles that together cover everything that was added. There are never more than 32, because
/// those that waste the least are joined.
#[derive(Clone, Debug, Default)]
pub struct Damage {
    rectangles: [Rectangle; CAPACITY],
    length: usize,
}

impl Damage {
    pub const fn new() -> Self {
        Self { rectangles: [Rectangle::EMPTY; CAPACITY], length: 0 }
    }

    pub fn add(&mut self, added: Rectangle) {
        let mut added = added;
        if added.is_empty() {
            return;
        }
        // A joined rectangle can touch others that the first one did not.
        while let Some(index) = self.rectangles().iter().position(|&old| wasted(old, added) <= 0) {
            added = added.joined(self.take(index));
        }
        if self.length == CAPACITY {
            let cheapest =
                (0..self.length).min_by_key(|&index| wasted(self.rectangles[index], added));
            let joined = cheapest.map_or(added, |index| added.joined(self.take(index)));
            return self.add(joined);
        }
        self.rectangles[self.length] = added;
        self.length += 1;
    }

    pub fn rectangles(&self) -> &[Rectangle] {
        &self.rectangles[..self.length]
    }

    pub fn is_empty(&self) -> bool {
        self.length == 0
    }

    pub fn clear(&mut self) {
        self.length = 0;
    }

    fn take(&mut self, index: usize) -> Rectangle {
        self.length -= 1;
        self.rectangles.swap(index, self.length);
        self.rectangles[self.length]
    }
}

/// The pixels that joining two rectangles would draw for nothing, or less than none if they overlap.
fn wasted(first: Rectangle, second: Rectangle) -> i64 {
    first.joined(second).area() - first.area() - second.area()
}

#[cfg(test)]
mod tests {
    use super::*;
    use random::Random;

    #[test]
    fn covers_all_that_was_added_and_stays_bounded() {
        let mut random = Random::new(7);
        for _ in 0..500 {
            let mut damage = Damage::new();
            let mut added = Vec::new();
            for _ in 0..random.below(200) {
                let mut number = |limit| random.below(limit) as i32;
                let one =
                    Rectangle::new(number(1000) - 20, number(700) - 20, number(60), number(60));
                damage.add(one);
                added.push(one);
                assert!(damage.rectangles().len() <= CAPACITY);
                assert!(damage.rectangles().iter().all(|rectangle| !rectangle.is_empty()));
            }
            for one in added {
                assert!(is_covered(one, damage.rectangles()), "{one:?}");
            }
        }
    }

    fn is_covered(one: Rectangle, by: &[Rectangle]) -> bool {
        (one.y()..one.bottom()).all(|y| {
            (one.x()..one.right()).all(|x| by.iter().any(|rectangle| rectangle.contains(x, y)))
        })
    }

    #[test]
    fn distant_parts_stay_apart_and_overlapping_ones_join() {
        let mut damage = Damage::new();
        damage.add(Rectangle::new(0, 0, 10, 10));
        damage.add(Rectangle::new(500, 500, 10, 10));
        assert_eq!(damage.rectangles().len(), 2);
        damage.add(Rectangle::new(10, 0, 10, 10));
        assert_eq!(damage.rectangles().len(), 2);
        assert!(damage.rectangles().contains(&Rectangle::new(0, 0, 20, 10)));
        damage.add(Rectangle::EMPTY);
        assert_eq!(damage.rectangles().len(), 2);
        damage.clear();
        assert!(damage.is_empty());
    }
}
