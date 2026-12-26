//! A question with fields and buttons, such as the login or a confirmation.

use crate::controls::{
    ButtonKind, CONTROL_HEIGHT, GAP, PADDING, button_width, draw_button, draw_ring,
};
use crate::field::Field;
use alloc::string::String;
use alloc::vec::Vec;
use graphics::palette::{BONE, ERROR, INK, MUTED, PAPER};
use graphics::{Canvas, Rectangle, Scale, TextStyle};
use windows::keys::{is_enter, usage};

const MARGIN: i32 = 24;
const WIDTH: i32 = 440;
const LINE: i32 = 20;
/// Between a label and its field, so that the ring of the focus covers no letter.
const LABEL_GAP: i32 = 4;

struct LabelledField {
    label: &'static str,
    field: Field,
    error: String,
}

struct Button {
    text: &'static str,
    kind: ButtonKind,
}

/// What a dialog wants after an input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    None,
    /// The button with this number, in the order in which they were added.
    Pressed(usize),
    /// Escape.
    Dismissed,
}

pub struct Dialog {
    heading: String,
    message: String,
    fields: Vec<LabelledField>,
    buttons: Vec<Button>,
    /// Counts the fields, then the buttons.
    focus: usize,
    /// While something runs, the text of the main button, and no input counts.
    busy: Option<&'static str>,
}

struct Layout {
    fields: Vec<Rectangle>,
    buttons: Vec<Rectangle>,
}

impl Dialog {
    pub fn new(heading: impl Into<String>) -> Self {
        Self {
            heading: heading.into(),
            message: String::new(),
            fields: Vec::new(),
            buttons: Vec::new(),
            focus: 0,
            busy: None,
        }
    }

    /// One line below the heading.
    pub fn message(mut self, message: impl Into<String>) -> Self {
        self.message = message.into();
        self
    }

    pub fn field(mut self, label: &'static str, field: Field) -> Self {
        self.fields.push(LabelledField { label, field, error: String::new() });
        self
    }

    /// The first button is the one at the bottom right.
    pub fn button(mut self, text: &'static str, kind: ButtonKind) -> Self {
        self.buttons.push(Button { text, kind });
        self
    }

    pub fn text(&self, field: usize) -> &str {
        self.fields.get(field).map_or("", |labelled| labelled.field.text())
    }

    /// Shows what is wrong with a field and goes there.
    pub fn set_error(&mut self, field: usize, error: impl Into<String>) {
        if let Some(labelled) = self.fields.get_mut(field) {
            labelled.error = error.into();
            self.focus = field;
        }
    }

    pub fn clear_errors(&mut self) {
        self.fields.iter_mut().for_each(|labelled| labelled.error.clear());
    }

    /// Clears the field and what was deleted from it.
    pub fn wipe(&mut self, field: usize) {
        if let Some(labelled) = self.fields.get_mut(field) {
            labelled.field.wipe();
        }
    }

    pub fn set_busy(&mut self, busy: Option<&'static str>) {
        self.busy = busy;
    }

    fn step(&mut self, is_forward: bool) {
        let count = self.fields.len() + self.buttons.len();
        self.focus = (self.focus + if is_forward { 1 } else { count - 1 }) % count;
    }

    pub fn press(&mut self, key: u32, character: u8, has_shift: bool) -> Answer {
        if self.busy.is_some() {
            return Answer::None;
        }
        let button = self.focus.checked_sub(self.fields.len());
        match (key, button) {
            (usage::ESCAPE, _) => return Answer::Dismissed,
            (usage::TAB, _) => self.step(!has_shift),
            (usage::DOWN, None) => self.step(true),
            (usage::UP, None) => self.step(false),
            // The buttons are drawn from the right.
            (usage::LEFT, Some(_)) => self.step(true),
            (usage::RIGHT, Some(_)) => self.step(false),
            (usage::SPACE, Some(button)) => return Answer::Pressed(button),
            (key, Some(button)) if is_enter(key) => return Answer::Pressed(button),
            (key, None) if is_enter(key) => {
                if self.focus + 1 == self.fields.len() {
                    return Answer::Pressed(0);
                }
                self.step(true);
            }
            (_, Some(_)) => {}
            (key, None) => {
                if let Some(labelled) = self.fields.get_mut(self.focus) {
                    let length = labelled.field.text().len();
                    labelled.field.press(key, character);
                    if labelled.field.text().len() != length {
                        labelled.error.clear();
                    }
                }
            }
        }
        Answer::None
    }

    /// `x` and `y` count from the corner of the dialog.
    pub fn click(&mut self, x: i32, y: i32, scale: Scale) -> Answer {
        if self.busy.is_some() {
            return Answer::None;
        }
        let layout = self.layout(scale);
        let find = |areas: &[Rectangle]| areas.iter().position(|area| area.contains(x, y));
        if let Some(field) = find(&layout.fields) {
            self.focus = field;
        } else if let Some(button) = find(&layout.buttons) {
            self.focus = self.fields.len() + button;
            return Answer::Pressed(button);
        }
        Answer::None
    }

    /// Whether text can be written at this position.
    pub fn is_field(&self, x: i32, y: i32, scale: Scale) -> bool {
        self.layout(scale).fields.iter().any(|area| area.contains(x, y))
    }

    fn heading_height(&self, scale: Scale) -> i32 {
        let message = if self.message.is_empty() { 0 } else { LINE + GAP };
        TextStyle::heading(scale).height() + scale.of(GAP + message)
    }

    /// A label, the field, and a line for an error.
    const FIELD_HEIGHT: i32 = LINE + LABEL_GAP + CONTROL_HEIGHT + LINE + 2 * GAP;

    pub fn size(&self, scale: Scale) -> (i32, i32) {
        let fields = self.fields.len() as i32 * scale.of(Self::FIELD_HEIGHT);
        let height =
            scale.of(2 * MARGIN + GAP + CONTROL_HEIGHT) + self.heading_height(scale) + fields;
        (scale.of(WIDTH), height)
    }

    fn layout(&self, scale: Scale) -> Layout {
        let (width, height) = self.size(scale);
        let inner = Rectangle::new(0, 0, width, height).inset(scale.of(MARGIN));
        let mut rest = inner.split_top(self.heading_height(scale)).1;
        let mut fields = Vec::new();
        for _ in &self.fields {
            let (area, below) = rest.split_top(scale.of(Self::FIELD_HEIGHT));
            let field = area.split_top(scale.of(LINE + LABEL_GAP)).1;
            fields.push(field.split_top(scale.of(CONTROL_HEIGHT)).0);
            rest = below;
        }
        let mut row = inner.split_bottom(scale.of(CONTROL_HEIGHT)).1;
        let mut buttons = Vec::new();
        for button in &self.buttons {
            let text = [button.text, self.busy.unwrap_or("")].into_iter().max_by_key(|t| t.len());
            let width = button_width(text.unwrap_or(button.text), scale);
            if button.kind == ButtonKind::Destructive {
                let (area, others) = row.split_left(width);
                buttons.push(area);
                row = others;
            } else {
                let (others, area) = row.split_right(width);
                buttons.push(area);
                row = others.split_right(scale.of(PADDING)).0;
            }
        }
        Layout { fields, buttons }
    }

    /// Draws into a canvas of exactly [`Self::size`].
    pub fn draw(&self, canvas: &Canvas, scale: Scale) {
        let (width, height) = self.size(scale);
        let whole = Rectangle::new(0, 0, width, height);
        canvas.fill(whole, PAPER);
        canvas.border(whole, scale.of(2), BONE);
        let inner = whole.inset(scale.of(MARGIN));
        let heading = TextStyle::heading(scale);
        let (top, below) = inner.split_top(heading.height());
        canvas.text_in(top, &self.heading, heading, INK);
        let message = below.split_top(scale.of(GAP)).1.split_top(scale.of(LINE)).0;
        let plain = TextStyle::plain(scale);
        canvas.text_in(message, &self.message, plain, MUTED);
        let layout = self.layout(scale);
        for (index, (labelled, &area)) in self.fields.iter().zip(&layout.fields).enumerate() {
            let has_focus = index == self.focus && self.busy.is_none();
            let line = Rectangle::new(area.x(), area.y(), area.width(), scale.of(LINE));
            canvas.text_in(line.moved(0, -scale.of(LINE + LABEL_GAP)), labelled.label, plain, INK);
            labelled.field.draw(canvas, area, scale, has_focus);
            let below = line.moved(0, area.height() + scale.of(4));
            canvas.text_in(below, &labelled.error, plain, ERROR);
            if has_focus {
                draw_ring(canvas, area, scale);
            }
        }
        for (index, (button, &area)) in self.buttons.iter().zip(&layout.buttons).enumerate() {
            let has_focus = self.fields.len() + index == self.focus && self.busy.is_none();
            let text = self.busy.filter(|_| index == 0).unwrap_or(button.text);
            draw_button(canvas, area, text, button.kind, scale, has_focus);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LETTER: u32 = 0x04;

    fn login() -> Dialog {
        Dialog::new("Log In")
            .field("Name", Field::new("", 32))
            .field("Password", Field::secret(128))
            .button("Log In", ButtonKind::Main)
            .button("Cancel", ButtonKind::Other)
            .button("Delete", ButtonKind::Destructive)
    }

    #[test]
    fn the_keyboard_reaches_everything() {
        let mut dialog = login();
        dialog.press(LETTER, b'a', false);
        assert_eq!(dialog.press(usage::ENTER, 0, false), Answer::None);
        dialog.press(LETTER, b'b', false);
        assert_eq!((dialog.text(0), dialog.text(1)), ("a", "b"));
        assert_eq!(dialog.press(usage::ENTER, 0, false), Answer::Pressed(0));
        for button in 0..3 {
            dialog.press(usage::TAB, 0, false);
            assert_eq!(dialog.press(usage::SPACE, b' ', false), Answer::Pressed(button));
        }
        dialog.press(usage::TAB, 0, false);
        dialog.press(LETTER, b'c', false);
        assert_eq!(dialog.text(0), "ac");
        dialog.press(usage::TAB, 0, true);
        assert_eq!(dialog.press(usage::ENTER, 0, false), Answer::Pressed(2));
        assert_eq!(dialog.press(usage::ESCAPE, 0, false), Answer::Dismissed);
    }

    #[test]
    fn an_error_stays_until_its_field_changes() {
        let mut dialog = login();
        dialog.set_error(1, "Wrong name or password");
        dialog.press(usage::LEFT, 0, false);
        dialog.press(usage::TAB, 0, true);
        dialog.press(LETTER, b'a', false);
        assert_eq!(dialog.fields[1].error, "Wrong name or password");
        dialog.press(usage::TAB, 0, false);
        dialog.press(LETTER, b'b', false);
        assert_eq!(dialog.fields[1].error, "");
    }

    #[test]
    fn nothing_overlaps_and_the_main_button_is_at_the_bottom_right() {
        for number in 1..=3 {
            let scale = Scale::from_number(number).unwrap();
            let dialog = login();
            let (width, height) = dialog.size(scale);
            let inner = Rectangle::new(0, 0, width, height).inset(scale.of(MARGIN));
            let layout = dialog.layout(scale);
            let all: Vec<_> = layout.fields.iter().chain(&layout.buttons).collect();
            for (index, one) in all.iter().enumerate() {
                assert!(inner.covers(**one) && one.height() >= scale.of(28));
                assert!(all[index + 1..].iter().all(|two| one.intersection(**two).is_empty()));
            }
            let main = layout.buttons[0];
            assert_eq!((main.right(), main.bottom()), (inner.right(), inner.bottom()));
        }
    }

    #[test]
    fn clicks_find_fields_and_buttons_unless_busy() {
        let mut dialog = login();
        let layout = dialog.layout(Scale::ONE);
        let center = |area: Rectangle| (area.x() + 5, area.y() + 5);
        let (x, y) = center(layout.fields[1]);
        assert_eq!(dialog.click(x, y, Scale::ONE), Answer::None);
        dialog.press(LETTER, b'b', false);
        assert_eq!(dialog.text(1), "b");
        let (x, y) = center(layout.buttons[1]);
        assert_eq!(dialog.click(x, y, Scale::ONE), Answer::Pressed(1));
        dialog.set_busy(Some("Checking"));
        assert_eq!(dialog.click(x, y, Scale::ONE), Answer::None);
        assert_eq!(dialog.press(usage::ENTER, 0, false), Answer::None);
    }
}
