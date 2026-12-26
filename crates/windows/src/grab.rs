//! Moving windows and changing their size, with the pointer or with keys.

use crate::stack::{Edges, Stack, WindowId};
use graphics::Rectangle;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrabKind {
    Move,
    Resize(Edges),
}

/// A window that is being changed.
#[derive(Clone, Copy, Debug)]
pub struct Grab {
    window: WindowId,
    kind: GrabKind,
    /// The frame at the start.
    start: Rectangle,
}

impl Grab {
    pub fn window(&self) -> WindowId {
        self.window
    }

    pub fn kind(&self) -> GrabKind {
        self.kind
    }
}

impl Stack {
    /// `None` if there is no such window or it is maximized.
    pub fn grab(&self, window: WindowId, kind: GrabKind) -> Option<Grab> {
        let found = self.get(window).filter(|window| !window.is_maximized())?;
        Some(Grab { window, kind, start: found.frame() })
    }

    /// Changes the window as if the pointer had moved this far since the start.
    pub fn drag(&mut self, grab: &Grab, right: i32, down: i32) {
        self.set_frame(grab, grab.start, right, down);
    }

    /// Changes the window by this much more.
    pub fn nudge(&mut self, grab: &Grab, right: i32, down: i32) {
        if let Some(frame) = self.get(grab.window).map(|window| window.frame()) {
            self.set_frame(grab, frame, right, down);
        }
    }

    /// Takes all changes back.
    pub fn cancel(&mut self, grab: &Grab) {
        self.change(grab.window, |window| window.frame = grab.start);
    }

    fn set_frame(&mut self, grab: &Grab, from: Rectangle, right: i32, down: i32) {
        let Some(window) = self.get(grab.window).filter(|window| !window.is_maximized()) else {
            return;
        };
        let frame = match grab.kind {
            GrabKind::Move => self.moved(from, right, down),
            GrabKind::Resize(edges) => self.resized(from, window.minimum, edges, right, down),
        };
        if frame != window.frame() {
            self.change(grab.window, |window| window.frame = frame);
        }
    }

    /// Part of the title bar stays where the pointer can reach it.
    fn moved(&self, frame: Rectangle, right: i32, down: i32) -> Rectangle {
        let usable = self.metrics.usable();
        let reachable = self.metrics.reachable();
        let first = usable.x() + reachable - frame.width();
        let last = (usable.right() - reachable).max(first);
        let x = frame.x().saturating_add(right).clamp(first, last);
        let y = frame.y().saturating_add(down).clamp(usable.y(), self.lowest_top());
        Rectangle::new(x, y, frame.width(), frame.height())
    }

    fn resized(
        &self,
        frame: Rectangle,
        minimum: (i32, i32),
        edges: Edges,
        right: i32,
        down: i32,
    ) -> Rectangle {
        let usable = self.metrics.usable();
        let reachable = self.metrics.reachable();
        let [mut first_x, mut last_x] = [frame.x(), frame.right()];
        let [mut first_y, mut last_y] = [frame.y(), frame.bottom()];
        if edges.left {
            let limit = (last_x - minimum.0).min(usable.right() - reachable);
            first_x = first_x.saturating_add(right).clamp(usable.x().min(first_x), limit);
        } else if edges.right {
            let limit = (first_x + minimum.0).max(usable.x() + reachable);
            last_x = last_x.saturating_add(right).clamp(limit, usable.right().max(last_x));
        }
        if edges.top {
            let limit = (last_y - minimum.1).min(self.lowest_top());
            first_y = first_y.saturating_add(down).clamp(usable.y().min(first_y), limit);
        } else if edges.bottom {
            let limit = first_y + minimum.1;
            last_y = last_y.saturating_add(down).clamp(limit, usable.bottom().max(last_y));
        }
        Rectangle::new(first_x, first_y, last_x - first_x, last_y - first_y)
    }

    /// The largest row for the top of a window whose title bar is above the panel.
    fn lowest_top(&self) -> i32 {
        let usable = self.metrics.usable();
        let bar = self.metrics.title_height() + self.metrics.border();
        (usable.bottom() - bar).max(usable.y())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Metrics, Title};
    use random::Random;

    fn stack_with_window() -> (Stack, WindowId) {
        let mut stack = Stack::new(Metrics::new(800, 600));
        let id = stack.open(Title::EMPTY, (400, 300), (200, 150)).unwrap();
        (stack, id)
    }

    fn frame(stack: &Stack, id: WindowId) -> Rectangle {
        stack.get(id).unwrap().frame()
    }

    #[test]
    fn a_move_keeps_the_size_and_can_be_taken_back() {
        let (mut stack, id) = stack_with_window();
        let before = frame(&stack, id);
        let grab = stack.grab(id, GrabKind::Move).unwrap();
        stack.drag(&grab, 10, 20);
        stack.drag(&grab, 30, 40);
        assert_eq!(frame(&stack, id), before.moved(30, 40));
        stack.nudge(&grab, 1, 2);
        assert_eq!(frame(&stack, id), before.moved(31, 42));
        stack.cancel(&grab);
        assert_eq!(frame(&stack, id), before);
    }

    #[test]
    fn only_the_taken_edges_move() {
        let (mut stack, id) = stack_with_window();
        let before = frame(&stack, id);
        let edges = Edges { left: true, bottom: true, ..Edges::default() };
        let grab = stack.grab(id, GrabKind::Resize(edges)).unwrap();
        stack.drag(&grab, 15, 25);
        let after = frame(&stack, id);
        assert_eq!((after.right(), after.y()), (before.right(), before.y()));
        assert_eq!((after.x(), after.bottom()), (before.x() + 15, before.bottom() + 25));
        stack.drag(&grab, i32::MAX, i32::MIN);
        let after = frame(&stack, id);
        assert_eq!((after.width(), after.height()), stack.metrics.minimum_frame(200, 150));
        assert_eq!((after.right(), after.y()), (before.right(), before.y()));
    }

    #[test]
    fn a_maximized_window_stays_as_it_is() {
        let (mut stack, id) = stack_with_window();
        let grab = stack.grab(id, GrabKind::Move).unwrap();
        stack.toggle_maximized(id);
        assert!(stack.grab(id, GrabKind::Move).is_none());
        stack.drag(&grab, 10, 10);
        assert_eq!(frame(&stack, id), stack.metrics.usable());
    }

    #[test]
    fn the_title_bar_stays_within_reach() {
        let mut random = Random::new(3);
        for size in [(800, 600), (3840, 2160), (300, 200)] {
            let mut stack = Stack::new(Metrics::new(size.0, size.1));
            let id = stack.open(Title::EMPTY, (400, 300), (100, 100)).unwrap();
            let minimum = stack.get(id).unwrap().minimum;
            for _ in 0..20_000 {
                let mut flag = || random.below(2) == 0;
                let edges = Edges { left: flag(), right: flag(), top: flag(), bottom: flag() };
                let kind = if flag() { GrabKind::Move } else { GrabKind::Resize(edges) };
                let grab = stack.grab(id, kind).unwrap();
                let mut distance = || match random.below(20) {
                    0 => i32::MIN,
                    1 => i32::MAX,
                    _ => random.below(400) as i32 - 200,
                };
                stack.drag(&grab, distance(), distance());
                let frame = frame(&stack, id);
                let usable = stack.metrics.usable();
                let bar = stack.metrics.title_bar(frame);
                let visible = bar.intersection(usable);
                assert_eq!(visible.height(), bar.height(), "{frame:?}");
                assert!(visible.width() >= stack.metrics.reachable() - stack.metrics.border());
                assert!(frame.width() >= minimum.0 && frame.height() >= minimum.1);
            }
        }
    }
}
