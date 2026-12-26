//! The panel at the bottom of the screen.

use crate::stack::{Stack, Window, WindowId};
use crate::title::Title;
use alloc::vec::Vec;
use graphics::palette::{BONE, DARK_BORDER, HIDE, INK, MARROW, PALE_HIDE};
use graphics::{Canvas, Rectangle, Scale, TextStyle};

const GAP: i32 = 4;
const PADDING: i32 = 12;
const WINDOW_BUTTON_WIDTH: i32 = 168;
const MARKER: i32 = 8;
/// The name of the user takes no more than this many characters of the panel.
const LONGEST_NAME: i32 = 16;
const LAUNCHERS: [(PanelItem, &str); 2] =
    [(PanelItem::Terminal, "Terminal"), (PanelItem::Files, "Files")];
const LOG_OUT: &str = "Log Out";

/// Something in the panel that can be pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelItem {
    Terminal,
    Files,
    Window(WindowId),
    LogOut,
}

pub struct Panel {
    user: Title,
    /// The item that the keyboard has reached, while the panel has the keyboard.
    selected: Option<PanelItem>,
}

struct Layout {
    items: Vec<(PanelItem, Rectangle)>,
    user: Rectangle,
}

impl Panel {
    pub fn new(user: Title) -> Self {
        Self { user, selected: None }
    }

    pub fn selected(&self) -> Option<PanelItem> {
        self.selected
    }

    /// Gives the panel the keyboard or takes it away.
    pub fn select(&mut self, stack: &mut Stack, item: Option<PanelItem>) {
        self.selected = item;
        stack.damage.add(stack.metrics().panel());
    }

    /// Goes to the next item in that direction, and from the last to the first.
    pub fn step(&mut self, stack: &mut Stack, is_forward: bool) {
        let items = self.layout(stack).items;
        let current = items.iter().position(|(item, _)| Some(*item) == self.selected);
        let next = match (current, is_forward) {
            (Some(index), true) => (index + 1) % items.len(),
            (Some(0), false) => items.len() - 1,
            (Some(index), false) => index - 1,
            // The window of the selected item is gone.
            (None, _) => 0,
        };
        self.select(stack, items.get(next).map(|(item, _)| *item));
    }

    pub fn hit(&self, stack: &Stack, x: i32, y: i32) -> Option<PanelItem> {
        let items = self.layout(stack).items;
        items.iter().find(|(_, area)| area.contains(x, y)).map(|(item, _)| *item)
    }

    fn layout(&self, stack: &Stack) -> Layout {
        let scale = stack.metrics().scale;
        let gap = scale.of(GAP);
        let style = TextStyle::plain(scale);
        let button_width = |text| style.width(text) + 2 * scale.of(PADDING);
        let mut rest = stack.metrics().panel().inset(gap);
        let mut items = Vec::new();
        for (item, text) in LAUNCHERS {
            let (area, others) = rest.split_left(button_width(text));
            items.push((item, area));
            rest = others.split_left(gap).1;
        }
        let (others, log_out) = rest.split_right(button_width(LOG_OUT));
        let name_width = style.width(self.user.as_str()).min(LONGEST_NAME * style.cell_width());
        let (others, user) = others.split_right(name_width + 2 * scale.of(PADDING));
        let (_, mut rest) = others.split_left(gap);
        let mut windows: Vec<WindowId> = stack.windows().iter().map(Window::id).collect();
        windows.sort_unstable();
        // There are at most twelve.
        let count = windows.len().max(1) as i32;
        let width = (rest.width() / count).min(scale.of(WINDOW_BUTTON_WIDTH) + gap);
        for id in windows {
            let (area, others) = rest.split_left(width);
            items.push((PanelItem::Window(id), area.split_right(gap).0));
            rest = others;
        }
        items.push((PanelItem::LogOut, log_out));
        Layout { items, user: user.split_left(scale.of(PADDING)).1 }
    }

    pub(crate) fn draw(&self, canvas: &Canvas, stack: &Stack) {
        let area = stack.metrics().panel();
        if area.intersection(canvas.clip()).is_empty() {
            return;
        }
        let scale = stack.metrics().scale;
        canvas.fill(area, INK);
        canvas.fill(area.split_top(scale.of(1)).0, DARK_BORDER);
        let layout = self.layout(stack);
        canvas.text_in(layout.user, self.user.as_str(), TextStyle::plain(scale), PALE_HIDE);
        for (item, area) in layout.items {
            let text = match item {
                PanelItem::Window(id) => match stack.get(id) {
                    Some(window) => window.title().as_str(),
                    None => continue,
                },
                PanelItem::LogOut => LOG_OUT,
                launcher => {
                    LAUNCHERS.iter().find(|(one, _)| *one == launcher).map_or("", |(_, text)| text)
                }
            };
            match item {
                PanelItem::Window(id) => {
                    let is_focused = stack.focused().is_some_and(|window| window.id() == id);
                    draw_window_button(canvas, area, text, scale, is_focused);
                }
                PanelItem::Terminal | PanelItem::Files | PanelItem::LogOut => {
                    canvas.border(area, scale.of(1), DARK_BORDER);
                    canvas.text_centered(area, text, TextStyle::plain(scale), BONE);
                }
            }
            if self.selected == Some(item) {
                canvas.border(area, scale.of(2), BONE);
            }
        }
    }
}

fn draw_window_button(
    canvas: &Canvas,
    area: Rectangle,
    text: &str,
    scale: Scale,
    is_focused: bool,
) {
    canvas.fill(area, if is_focused { MARROW } else { HIDE });
    let mut text_area = area.split_left(scale.of(PADDING)).1;
    let mut style = TextStyle::plain(scale);
    if is_focused {
        let marker = scale.of(MARKER);
        let (place, rest) = text_area.split_left(marker);
        canvas.fill(place.centered(marker, marker), BONE);
        text_area = rest.split_left(scale.of(GAP)).1;
        style = TextStyle::bold(scale);
    }
    canvas.text_in(text_area, text, style, BONE);
}
