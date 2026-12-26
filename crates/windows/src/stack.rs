//! The windows in their order from back to front, and which of them has the focus.

use crate::metrics::Metrics;
use crate::title::Title;
use alloc::vec::Vec;
use graphics::{Damage, PointerShape, Rectangle};

/// Names a window as long as the desktop runs. No number is used twice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WindowId(u64);

/// The edges that follow the pointer when a window changes its size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edges {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

impl Edges {
    /// What the arrow keys move.
    pub const LAST: Self = Self { left: false, right: true, top: false, bottom: true };

    pub fn pointer_shape(self) -> PointerShape {
        match (self.left || self.right, self.top || self.bottom) {
            (true, true) => PointerShape::ResizeDiagonal,
            (true, false) => PointerShape::ResizeAcross,
            (false, true) => PointerShape::ResizeDown,
            (false, false) => PointerShape::Arrow,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Title,
    Maximize,
    Close,
    Content,
    Edge(Edges),
}

/// What lies at a position of the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Desk,
    Panel,
    Window(WindowId, Part),
}

#[derive(Clone, Copy, Debug)]
pub struct Window {
    id: WindowId,
    title: Title,
    pub(crate) frame: Rectangle,
    pub(crate) minimum: (i32, i32),
    /// The frame before it was maximized.
    restored: Option<Rectangle>,
    is_responding: bool,
}

impl Window {
    pub fn id(&self) -> WindowId {
        self.id
    }

    pub fn title(&self) -> &Title {
        &self.title
    }

    pub fn is_responding(&self) -> bool {
        self.is_responding
    }

    pub fn is_maximized(&self) -> bool {
        self.restored.is_some()
    }

    /// Where the window is with its border.
    pub fn frame(&self) -> Rectangle {
        self.frame
    }
}

/// All windows. The last one is in front and has the focus.
pub struct Stack {
    pub(crate) metrics: Metrics,
    pub(crate) windows: Vec<Window>,
    /// What has to be drawn again.
    pub damage: Damage,
    next_id: u64,
}

impl Stack {
    pub const MOST_WINDOWS: usize = 12;
    /// New windows are placed in this many steps from the corner, then from the start again.
    const PLACES: u64 = 8;
    const FIRST_PLACE: i32 = 24;

    pub fn new(metrics: Metrics) -> Self {
        Self { metrics, windows: Vec::new(), damage: Damage::new(), next_id: 0 }
    }

    pub fn metrics(&self) -> Metrics {
        self.metrics
    }

    /// From back to front.
    pub fn windows(&self) -> &[Window] {
        &self.windows
    }

    pub fn get(&self, id: WindowId) -> Option<&Window> {
        self.windows.iter().find(|window| window.id == id)
    }

    pub fn focused(&self) -> Option<&Window> {
        self.windows.last()
    }

    /// Opens a window in front of all others. `None` if there are too many.
    pub fn open(
        &mut self,
        title: Title,
        size: (i32, i32),
        minimum: (i32, i32),
    ) -> Option<WindowId> {
        if self.windows.len() >= Self::MOST_WINDOWS {
            return None;
        }
        let metrics = self.metrics;
        let usable = metrics.usable();
        let minimum = metrics.minimum_frame(minimum.0, minimum.1);
        let size = metrics.frame_size(size.0, size.1);
        let width = size.0.clamp(minimum.0, usable.width());
        let height = size.1.clamp(minimum.1, usable.height());
        let step = (self.next_id % Self::PLACES) as i32;
        let distance = metrics.scale.of(Self::FIRST_PLACE) + step * metrics.title_height();
        let x = distance.min(usable.right() - width);
        let y = distance.min(usable.bottom() - height);
        let id = WindowId(self.next_id);
        self.next_id += 1;
        self.damage_focused();
        let frame = Rectangle::new(x, y, width, height);
        self.windows.push(Window {
            id,
            title,
            frame,
            minimum,
            restored: None,
            is_responding: true,
        });
        self.damage_focused();
        Some(id)
    }

    pub fn close(&mut self, id: WindowId) {
        if let Some(index) = self.index(id) {
            let window = self.windows.remove(index);
            self.damage.add(window.frame);
            self.damage_focused();
            self.damage.add(self.metrics.panel());
        }
    }

    /// Brings a window to the front.
    pub fn focus(&mut self, id: WindowId) {
        if let Some(index) = self.index(id)
            && index + 1 != self.windows.len()
        {
            self.damage_focused();
            self.windows[index..].rotate_left(1);
            self.damage_focused();
        }
    }

    /// Brings the window at the back to the front, so that repeating it reaches all.
    pub fn focus_next(&mut self) {
        if let Some(first) = self.windows.first() {
            self.focus(first.id);
        }
    }

    /// Puts the window in front behind all others.
    pub fn focus_previous(&mut self) {
        if self.windows.len() > 1 {
            self.damage_focused();
            self.windows.rotate_right(1);
            self.damage_focused();
        }
    }

    pub fn set_title(&mut self, id: WindowId, title: Title) {
        self.change(id, |window| window.title = title);
    }

    pub fn set_responding(&mut self, id: WindowId, is_responding: bool) {
        self.change(id, |window| window.is_responding = is_responding);
    }

    /// Makes a window as large as possible, or as it was before.
    pub fn toggle_maximized(&mut self, id: WindowId) {
        let usable = self.metrics.usable();
        self.change(id, |window| match window.restored.take() {
            Some(frame) => window.frame = frame,
            None => window.restored = Some(core::mem::replace(&mut window.frame, usable)),
        });
    }

    /// The area for the pixels of the program.
    pub fn content(&self, id: WindowId) -> Option<Rectangle> {
        self.get(id).map(|window| self.metrics.content(window.frame))
    }

    /// Notes that `area` of the content has changed.
    pub fn damage_content(&mut self, id: WindowId, area: Rectangle) {
        if let Some(content) = self.content(id) {
            self.damage.add(area.moved(content.x(), content.y()).intersection(content));
        }
    }

    pub fn hit(&self, x: i32, y: i32) -> Hit {
        if self.metrics.panel().contains(x, y) {
            return Hit::Panel;
        }
        let margin = -self.metrics.grab_margin();
        let found = self.windows.iter().rev().find(|window| {
            let is_fixed = window.is_maximized();
            window.frame.inset(if is_fixed { 0 } else { margin }).contains(x, y)
        });
        found.map_or(Hit::Desk, |window| Hit::Window(window.id, self.part(window, x, y)))
    }

    fn part(&self, window: &Window, x: i32, y: i32) -> Part {
        let (maximize, close) = self.metrics.title_buttons(window.frame);
        if self.metrics.content(window.frame).contains(x, y) {
            Part::Content
        } else if close.contains(x, y) {
            Part::Close
        } else if maximize.contains(x, y) {
            Part::Maximize
        } else if window.is_maximized() || self.metrics.title_bar(window.frame).contains(x, y) {
            Part::Title
        } else {
            let inner = window.frame.inset(self.metrics.border());
            let corners = window.frame.inset(self.metrics.corner());
            let is_beside = x < inner.x() || x >= inner.right();
            let is_above_or_below = y < inner.y() || y >= inner.bottom();
            Part::Edge(Edges {
                left: x < if is_above_or_below { corners.x() } else { inner.x() },
                right: x >= if is_above_or_below { corners.right() } else { inner.right() },
                top: y < if is_beside { corners.y() } else { inner.y() },
                bottom: y >= if is_beside { corners.bottom() } else { inner.bottom() },
            })
        }
    }

    pub(crate) fn index(&self, id: WindowId) -> Option<usize> {
        self.windows.iter().position(|window| window.id == id)
    }

    /// Notes the area before and after the change, and the panel, which shows titles.
    pub(crate) fn change(&mut self, id: WindowId, action: impl FnOnce(&mut Window)) {
        if let Some(window) = self.windows.iter_mut().find(|window| window.id == id) {
            self.damage.add(window.frame);
            action(window);
            self.damage.add(window.frame);
            self.damage.add(self.metrics.panel());
        }
    }

    /// The window with the focus looks different from the others, also in the panel.
    fn damage_focused(&mut self) {
        if let Some(window) = self.windows.last() {
            self.damage.add(window.frame);
            self.damage.add(self.metrics.panel());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stack() -> Stack {
        Stack::new(Metrics::new(1280, 800))
    }

    fn open(stack: &mut Stack) -> WindowId {
        stack.open(Title::new("Test"), (400, 300), (100, 100)).unwrap()
    }

    fn order(stack: &Stack) -> Vec<WindowId> {
        stack.windows().iter().map(Window::id).collect()
    }

    #[test]
    fn the_focus_goes_with_the_front() {
        let mut stack = stack();
        let [first, second, third] = [(); 3].map(|()| open(&mut stack));
        assert_eq!(order(&stack), [first, second, third]);
        stack.focus(first);
        assert_eq!(order(&stack), [second, third, first]);
        stack.focus_next();
        assert_eq!(order(&stack), [third, first, second]);
        stack.focus_previous();
        assert_eq!(order(&stack), [second, third, first]);
        stack.close(first);
        assert_eq!(stack.focused().map(Window::id), Some(third));
        assert_ne!(open(&mut stack), first);
    }

    #[test]
    fn there_is_a_limit_and_every_window_fits() {
        for (width, height) in [(1280, 800), (640, 480), (3840, 2160), (100, 80)] {
            let mut stack = Stack::new(Metrics::new(width, height));
            for _ in 0..Stack::MOST_WINDOWS {
                let id = stack.open(Title::EMPTY, (9000, 10), (5000, 10)).unwrap();
                assert!(stack.metrics.usable().covers(stack.get(id).unwrap().frame));
            }
            assert!(stack.open(Title::EMPTY, (1, 1), (1, 1)).is_none());
        }
    }

    #[test]
    fn every_part_is_found_where_it_is() {
        let mut stack = stack();
        let id = open(&mut stack);
        let frame = stack.get(id).unwrap().frame;
        let part = |x, y| match stack.hit(x, y) {
            Hit::Window(found, part) => {
                assert_eq!(found, id);
                Some(part)
            }
            _ => None,
        };
        let (left, top) = (frame.x(), frame.y());
        assert_eq!(part(left + 100, top + 10), Some(Part::Title));
        assert_eq!(part(frame.right() - 10, top + 10), Some(Part::Close));
        assert_eq!(part(frame.right() - 40, top + 10), Some(Part::Maximize));
        assert_eq!(part(left + 2, top + 30), Some(Part::Content));
        let edge = |left, right, top, bottom| Some(Part::Edge(Edges { left, right, top, bottom }));
        assert_eq!(part(left - 4, top + 100), edge(true, false, false, false));
        assert_eq!(part(left - 5, top + 100), None);
        assert_eq!(part(left, top), edge(true, false, true, false));
        assert_eq!(part(frame.right() + 3, frame.bottom() - 10), edge(false, true, false, true));
        assert_eq!(part(left + 100, frame.bottom()), edge(false, false, false, true));
        assert_eq!(stack.hit(10, 799), Hit::Panel);
        assert_eq!(stack.hit(1000, 700), Hit::Desk);
        let front = open(&mut stack);
        let content = stack.content(front).unwrap();
        assert_eq!(stack.hit(content.x(), content.y()), Hit::Window(front, Part::Content));
    }

    #[test]
    fn maximizing_twice_changes_nothing() {
        let mut stack = stack();
        let id = open(&mut stack);
        let before = stack.get(id).unwrap().frame;
        stack.toggle_maximized(id);
        assert_eq!(stack.get(id).unwrap().frame, stack.metrics.usable());
        assert_eq!(stack.hit(0, 0), Hit::Window(id, Part::Title));
        stack.toggle_maximized(id);
        assert_eq!(stack.get(id).unwrap().frame, before);
    }
}
