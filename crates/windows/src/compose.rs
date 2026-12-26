//! Draws the windows, the panel and the pointer over each other.

use crate::metrics::Metrics;
use crate::panel::Panel;
use crate::stack::{Stack, Window, WindowId};
use graphics::palette::{BONE, CONTROL, DARK_BORDER, DESK, HIDE, MARROW, PALE_HIDE};
use graphics::{Canvas, PointerShape, Rectangle, TextStyle};

const PADDING: i32 = 12;
const MARKER: i32 = 8;
const MARKER_GAP: i32 = 4;
/// The size of the signs on the buttons in a title bar.
const SIGN: i32 = 12;
const NOT_RESPONDING: &str = "Not Responding: ";

/// Everything that can be seen.
pub struct Scene<'a> {
    pub stack: &'a Stack,
    /// The pixels of a window, if its program has shown any.
    pub surfaces: &'a dyn Fn(WindowId) -> Option<Canvas<'a>>,
    /// Only while a user is logged in.
    pub panel: Option<&'a Panel>,
    /// A dialog or the login, with the position of its corner. It lies above all windows, and dims
    /// what a logged in user has open.
    pub dialog: Option<(Canvas<'a>, i32, i32)>,
    pub pointer: Option<(PointerShape, i32, i32)>,
}

/// Draws what lies in `area` from back to front.
pub fn compose(canvas: &Canvas, scene: &Scene, area: Rectangle) {
    let canvas = canvas.clipped(area);
    let windows = scene.stack.windows();
    let metrics = scene.stack.metrics();
    // Nothing behind a window that covers everything can be seen.
    let first = windows.iter().rposition(|window| window.frame().covers(canvas.clip()));
    if first.is_none() {
        canvas.fill(area, DESK);
    }
    let front = windows.len().saturating_sub(1);
    for (index, window) in windows.iter().enumerate().skip(first.unwrap_or(0)) {
        if !window.frame().intersection(canvas.clip()).is_empty() {
            draw_decoration(&canvas, metrics, window, index == front);
            draw_content(&canvas, metrics, window, (scene.surfaces)(window.id()));
        }
    }
    if let Some(panel) = scene.panel {
        panel.draw(&canvas, scene.stack);
    }
    if let Some((dialog, x, y)) = &scene.dialog {
        if scene.panel.is_some() {
            canvas.dim(area);
        }
        canvas.copy(dialog, *x, *y);
    }
    if let Some((shape, x, y)) = scene.pointer {
        shape.draw(&canvas, x, y, metrics.scale);
    }
}

fn draw_content(canvas: &Canvas, metrics: Metrics, window: &Window, surface: Option<Canvas>) {
    let content = metrics.content(window.frame());
    let shown = surface.map_or(Rectangle::EMPTY, |surface| {
        canvas.clipped(content).copy(&surface, content.x(), content.y());
        surface.bounds()
    });
    // A program that hasn't followed a change of the size yet leaves a gap.
    let (above, below) = content.split_top(shown.height());
    canvas.fill(above.split_left(shown.width()).1, CONTROL);
    canvas.fill(below, CONTROL);
}

fn draw_decoration(canvas: &Canvas, metrics: Metrics, window: &Window, is_focused: bool) {
    let scale = metrics.scale;
    let bar = metrics.title_bar(window.frame());
    let (fill, border) = if is_focused { (MARROW, BONE) } else { (HIDE, DARK_BORDER) };
    canvas.border(window.frame(), metrics.border(), border);
    canvas.fill(bar, fill);
    let (maximize, close) = metrics.title_buttons(window.frame());
    let buttons = maximize.width() + close.width();
    let mut text = bar.split_right(buttons).0.split_left(scale.of(PADDING)).1;
    let (style, color) = if is_focused {
        let (marker, rest) = text.split_left(scale.of(MARKER));
        canvas.fill(marker.centered(scale.of(MARKER), scale.of(MARKER)), BONE);
        text = rest.split_left(scale.of(MARKER_GAP)).1;
        (TextStyle::bold(scale), BONE)
    } else {
        (TextStyle::plain(scale), PALE_HIDE)
    };
    if !window.is_responding() {
        canvas.text_in(text, NOT_RESPONDING, style, color);
        text = text.split_left(style.width(NOT_RESPONDING)).1;
    }
    canvas.text_in(text, window.title().as_str(), style, color);
    let sign = |button: Rectangle| button.centered(scale.of(SIGN), scale.of(SIGN));
    let square = sign(maximize);
    canvas.border(square, scale.of(1), color);
    if window.is_maximized() {
        canvas.border(square.inset(scale.of(3)), scale.of(1), color);
    } else {
        canvas.fill(square.split_top(scale.of(3)).0, color);
    }
    let cross = sign(close);
    for step in 0..SIGN {
        let dot = Rectangle::new(cross.x(), cross.y(), scale.of(2), scale.of(1));
        let across = step.min(SIGN - 2);
        canvas.fill(dot.moved(scale.of(across), scale.of(step)), color);
        canvas.fill(dot.moved(scale.of(SIGN - 2 - across), scale.of(step)), color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Edges, GrabKind, PanelItem, Title};
    use graphics::as_pixels;
    use random::Random;
    use std::collections::BTreeMap;

    const WIDTH: i32 = 240;
    const HEIGHT: i32 = 180;

    /// A desktop whose picture is kept up to date by damage alone.
    struct World {
        random: Random,
        stack: Stack,
        surfaces: BTreeMap<WindowId, (i32, i32, Vec<u32>)>,
        panel: Panel,
        pointer: (PointerShape, i32, i32),
        dialog: Option<Vec<u32>>,
        picture: Vec<u32>,
    }

    impl World {
        const DIALOG: (i32, i32, i32, i32) = (30, 20, 100, 60);

        fn below(&mut self, limit: i32) -> i32 {
            self.random.below(limit as u64) as i32
        }

        fn any_window(&mut self) -> Option<WindowId> {
            let count = self.stack.windows().len();
            (count > 0).then(|| {
                let index = self.below(count as i32) as usize;
                self.stack.windows()[index].id()
            })
        }

        fn add_pointer_damage(&mut self) {
            let (shape, x, y) = self.pointer;
            self.stack.damage.add(shape.area(x, y, self.stack.metrics().scale));
        }

        fn change(&mut self) {
            match self.below(11) {
                0 => {
                    let size = (self.below(300) + 1, self.below(200) + 1);
                    let title = Title::new(&"Window Title"[..self.below(12) as usize]);
                    self.stack.open(title, size, (1, 1));
                }
                1 if self.below(3) == 0 => {
                    if let Some(id) = self.any_window() {
                        self.stack.close(id);
                        self.surfaces.remove(&id);
                    }
                }
                1 | 2 => self.draw_surface(),
                3 => self.stack.focus_next(),
                4 => self.stack.focus_previous(),
                5 => {
                    if let Some(id) = self.any_window() {
                        self.stack.focus(id);
                    }
                }
                6 => {
                    if let Some(id) = self.any_window() {
                        self.stack.toggle_maximized(id);
                    }
                }
                7 => {
                    if let Some(id) = self.any_window() {
                        let is_responding = self.below(2) == 0;
                        self.stack.set_responding(id, is_responding);
                    }
                }
                8 => {
                    self.panel.step(&mut self.stack, true);
                    if self.below(2) == 0 {
                        self.panel.select(&mut self.stack, None::<PanelItem>);
                    }
                }
                9 => self.toggle_dialog(),
                _ => self.move_things(),
            }
        }

        fn draw_surface(&mut self) {
            let Some(id) = self.any_window() else { return };
            let (width, height) = (self.below(200) + 1, self.below(150) + 1);
            let color = self.random.next_number() as u32;
            let is_new = self.below(2) == 0 || !self.surfaces.contains_key(&id);
            if is_new {
                let pixels = vec![color; (width * height) as usize];
                self.surfaces.insert(id, (width, height, pixels));
                self.stack.damage_content(id, Rectangle::new(0, 0, i32::MAX, i32::MAX));
            } else if let Some((columns, rows, pixels)) = self.surfaces.get_mut(&id) {
                let area = Rectangle::new(width / 2, height / 2, 20, 10)
                    .intersection(Rectangle::new(0, 0, *columns, *rows));
                for y in area.y()..area.bottom() {
                    for x in area.x()..area.right() {
                        pixels[(y * *columns + x) as usize] = color;
                    }
                }
                self.stack.damage_content(id, area);
            }
        }

        fn toggle_dialog(&mut self) {
            self.dialog = match self.dialog {
                Some(_) => None,
                None => Some(vec![5; (Self::DIALOG.2 * Self::DIALOG.3) as usize]),
            };
            self.stack.damage.add(self.stack.metrics().screen);
        }

        fn move_things(&mut self) {
            self.add_pointer_damage();
            let shape = if self.below(2) == 0 { PointerShape::Arrow } else { PointerShape::Text };
            self.pointer = (shape, self.below(WIDTH), self.below(HEIGHT));
            self.add_pointer_damage();
            let Some(id) = self.any_window() else { return };
            let mut flag = || self.random.below(2) == 0;
            let edges = Edges { left: flag(), right: flag(), top: flag(), bottom: flag() };
            let kind = if flag() { GrabKind::Move } else { GrabKind::Resize(edges) };
            if let Some(grab) = self.stack.grab(id, kind) {
                let (right, down) = (self.below(200) - 100, self.below(200) - 100);
                self.stack.drag(&grab, right, down);
                if self.below(4) == 0 {
                    self.stack.cancel(&grab);
                }
            }
        }

        fn draw(&mut self, areas: &[Rectangle], mut picture: Vec<u32>) -> Vec<u32> {
            let mut copies: BTreeMap<_, _> = self
                .surfaces
                .iter_mut()
                .map(|(id, (width, height, pixels))| {
                    let stride = *width as usize;
                    (*id, Canvas::new(as_pixels(pixels), *width, *height, stride).unwrap())
                })
                .collect();
            copies.retain(|id, _| self.stack.get(*id).is_some());
            let (x, y, width, height) = Self::DIALOG;
            let dialog = self.dialog.as_mut().map(|pixels| {
                (Canvas::new(as_pixels(pixels), width, height, width as usize).unwrap(), x, y)
            });
            let scene = Scene {
                stack: &self.stack,
                surfaces: &|id| copies.get(&id).copied(),
                panel: Some(&self.panel),
                dialog,
                pointer: Some(self.pointer),
            };
            let canvas =
                Canvas::new(as_pixels(&mut picture), WIDTH, HEIGHT, WIDTH as usize).unwrap();
            for &area in areas {
                compose(&canvas, &scene, area);
            }
            picture
        }
    }

    #[test]
    fn drawing_the_damage_gives_the_same_picture_as_drawing_everything() {
        for seed in 1..=40 {
            let stack = Stack::new(Metrics::new(WIDTH as u32, HEIGHT as u32));
            let mut world = World {
                random: Random::new(seed),
                stack,
                surfaces: BTreeMap::new(),
                panel: Panel::new(Title::new("will")),
                pointer: (PointerShape::Arrow, 0, 0),
                dialog: None,
                picture: vec![0; (WIDTH * HEIGHT) as usize],
            };
            let screen = world.stack.metrics().screen;
            world.stack.damage.add(screen);
            for step in 0..300 {
                for _ in 0..=world.below(3) {
                    world.change();
                }
                let damage = core::mem::take(&mut world.stack.damage);
                let picture = core::mem::take(&mut world.picture);
                world.picture = world.draw(damage.rectangles(), picture);
                let expected = world.draw(&[screen], vec![1; (WIDTH * HEIGHT) as usize]);
                assert!(world.picture == expected, "seed {seed}, step {step}");
            }
        }
    }
}
