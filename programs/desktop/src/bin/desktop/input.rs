//! What keys, buttons and the wheel do.

use crate::state::Desktop;
use abi::{InputKind, RawInputEvent, buttons, modifiers};
use core::time::Duration;
use graphics::{PointerShape, Rectangle};
use user::system::clock;
use windows::keys::{self, Shortcut, is_enter, usage};
use windows::{Edges, Grab, GrabKind, Hit, PanelItem, Part, ToProgram, WindowId};

/// Two presses in this time are a double click.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// How far an arrow key moves a window.
const KEY_STEP: i32 = 16;

/// What the mouse or the arrow keys are changing.
#[derive(Clone, Copy)]
enum Action {
    None,
    /// A window follows the pointer, which was here at the start.
    Drag(Grab, i32, i32),
    /// A window follows the arrow keys.
    Keys(Grab),
    /// A button is held that was pressed in the content of this window.
    Hold(WindowId),
}

pub struct Pointer {
    x: i32,
    y: i32,
    shape: PointerShape,
    action: Action,
    has_moved: bool,
    /// When a title bar was last pressed, and of which window.
    last_press: Option<(Duration, WindowId)>,
}

impl Pointer {
    pub fn new(screen: Rectangle) -> Self {
        let middle = screen.centered(0, 0);
        Self {
            x: middle.x(),
            y: middle.y(),
            shape: PointerShape::Arrow,
            action: Action::None,
            has_moved: false,
            last_press: None,
        }
    }

    pub fn shape_and_place(&self) -> (PointerShape, i32, i32) {
        (self.shape, self.x, self.y)
    }

    /// Lets go of everything.
    pub fn release(&mut self) {
        self.action = Action::None;
    }
}

impl Desktop {
    pub fn handle_input(&mut self, event: &RawInputEvent) {
        match InputKind::from_number(event.kind) {
            Some(InputKind::PointerMoved) => self.move_pointer(event.x, event.y),
            Some(InputKind::ButtonPressed) => self.press_button(event.code),
            Some(InputKind::ButtonReleased) => self.release_button(event.code),
            Some(InputKind::WheelTurned) => self.turn_wheel(event.y),
            Some(InputKind::Lost) => self.pointer.release(),
            Some(_) => self.handle_key(event),
            None => {}
        }
    }

    fn damage_pointer(&mut self) {
        let Pointer { shape, x, y, .. } = self.pointer;
        self.stack.damage.add(shape.area(x, y, self.stack.metrics().scale));
    }

    fn move_pointer(&mut self, right: i32, down: i32) {
        let screen = self.stack.metrics().screen;
        self.damage_pointer();
        let pointer = &mut self.pointer;
        pointer.x = pointer.x.saturating_add(right).clamp(0, (screen.right() - 1).max(0));
        pointer.y = pointer.y.saturating_add(down).clamp(0, (screen.bottom() - 1).max(0));
        pointer.has_moved = true;
        self.damage_pointer();
    }

    /// What is under the pointer can change while it stands still.
    pub fn update_pointer_shape(&mut self) {
        let shape = self.shape_here();
        if shape != self.pointer.shape {
            self.damage_pointer();
            self.pointer.shape = shape;
            self.damage_pointer();
        }
    }

    /// Does once for many small movements what follows from them.
    pub fn finish_motion(&mut self) {
        if !core::mem::take(&mut self.pointer.has_moved) {
            return;
        }
        let Pointer { x, y, action, .. } = self.pointer;
        let window = match action {
            Action::Drag(grab, from_x, from_y) => {
                return self.stack.drag(&grab, x - from_x, y - from_y);
            }
            Action::Keys(_) => return,
            Action::Hold(window) => window,
            Action::None if self.dialog.is_some() => return,
            Action::None => match self.stack.hit(x, y) {
                Hit::Window(window, Part::Content) => window,
                _ => return,
            },
        };
        self.send_at_pointer(window, |x, y| ToProgram::Pointer { x, y });
    }

    fn shape_here(&self) -> PointerShape {
        let Pointer { x, y, action, .. } = self.pointer;
        match action {
            Action::Drag(grab, ..) => return shape_of(grab.kind()),
            Action::Keys(_) => return PointerShape::Arrow,
            Action::None | Action::Hold(_) => {}
        }
        if let Some(dialog) = &self.dialog {
            let is_field = dialog.is_field(x, y);
            return if is_field { PointerShape::Text } else { PointerShape::Arrow };
        }
        match self.stack.hit(x, y) {
            Hit::Window(_, Part::Edge(edges)) => edges.pointer_shape(),
            Hit::Window(window, Part::Content) => {
                let connection = self.connections.iter().find(|one| one.window == Some(window));
                connection.map_or(PointerShape::Arrow, |connection| connection.shape)
            }
            _ => PointerShape::Arrow,
        }
    }

    fn send(&self, window: WindowId, message: &ToProgram) {
        if let Some(connection) = self.connections.iter().find(|one| one.window == Some(window)) {
            // A program that takes no messages loses them.
            connection.send(message);
        }
    }

    fn send_at_pointer(&self, window: WindowId, message: impl FnOnce(i32, i32) -> ToProgram) {
        if let Some(content) = self.stack.content(window) {
            let (x, y) = (self.pointer.x - content.x(), self.pointer.y - content.y());
            self.send(window, &message(x, y));
        }
    }

    fn press_button(&mut self, button: u32) {
        self.finish_motion();
        let Pointer { x, y, .. } = self.pointer;
        if let Some(dialog) = &mut self.dialog {
            if button == buttons::LEFT {
                let answer = dialog.click(x, y);
                self.answer(answer);
            }
            return;
        }
        self.leave_panel();
        if let Action::Keys(_) = self.pointer.action {
            self.pointer.action = Action::None;
        }
        match self.stack.hit(x, y) {
            Hit::Desk => {}
            Hit::Panel => {
                let item = self
                    .session
                    .as_ref()
                    .and_then(|session| session.panel.hit(&self.stack, x, y))
                    .filter(|_| button == buttons::LEFT);
                if let Some(item) = item {
                    self.activate(item);
                }
            }
            Hit::Window(window, part) => {
                self.stack.focus(window);
                if part == Part::Content {
                    self.pointer.action = Action::Hold(window);
                    self.send_at_pointer(window, |x, y| ToProgram::Button {
                        button,
                        is_pressed: true,
                        x,
                        y,
                    });
                } else if button == buttons::LEFT {
                    self.press_decoration(window, part);
                }
            }
        }
    }

    fn press_decoration(&mut self, window: WindowId, part: Part) {
        let kind = match part {
            Part::Close => return self.close(window),
            Part::Maximize => return self.stack.toggle_maximized(window),
            Part::Edge(edges) => GrabKind::Resize(edges),
            Part::Title | Part::Content => {
                let now = clock();
                let last = self.pointer.last_press.replace((now, window));
                let is_double = last.is_some_and(|(time, before)| {
                    before == window && now.saturating_sub(time) < DOUBLE_CLICK
                });
                if is_double {
                    self.pointer.last_press = None;
                    return self.stack.toggle_maximized(window);
                }
                GrabKind::Move
            }
        };
        if let Some(grab) = self.stack.grab(window, kind) {
            self.pointer.action = Action::Drag(grab, self.pointer.x, self.pointer.y);
        }
    }

    fn release_button(&mut self, button: u32) {
        self.finish_motion();
        if let Action::Hold(window) = self.pointer.action {
            self.send_at_pointer(window, |x, y| ToProgram::Button {
                button,
                is_pressed: false,
                x,
                y,
            });
        }
        if button == buttons::LEFT || matches!(self.pointer.action, Action::Hold(_)) {
            self.pointer.release();
        }
    }

    fn turn_wheel(&mut self, steps: i32) {
        if self.dialog.is_none()
            && let Hit::Window(window, Part::Content) =
                self.stack.hit(self.pointer.x, self.pointer.y)
        {
            self.send(window, &ToProgram::Wheel { steps });
        }
    }

    /// Asks a program to close its window, or the user whether to end one that doesn't.
    fn close(&mut self, window: WindowId) {
        if self.stack.get(window).is_some_and(|window| !window.is_responding()) {
            return self.ask_to_end(window);
        }
        let found = self.connections.iter_mut().find(|one| one.window == Some(window));
        if let Some(connection) = found {
            connection.ask_to_close(clock());
        }
    }

    fn handle_key(&mut self, event: &RawInputEvent) {
        let is_down = keys::is_down(event);
        let character = u8::try_from(event.character).unwrap_or_default();
        if let Some(dialog) = &mut self.dialog {
            if is_down {
                let has_shift = event.modifiers & modifiers::SHIFT != 0;
                let answer = dialog.press(event.code, character, has_shift);
                self.answer(answer);
            }
            return;
        }
        if self.session.is_none() {
            return;
        }
        if let Action::Keys(grab) = self.pointer.action {
            if is_down {
                self.change_with_keys(&grab, event.code);
            }
            return;
        }
        if let Some(shortcut) = Shortcut::of(event) {
            return self.follow(shortcut);
        }
        let selected = self.session.as_ref().and_then(|session| session.panel.selected());
        if let Some(item) = selected {
            if is_down {
                self.press_in_panel(item, event);
            }
        } else if let Some(message) = ToProgram::key(event)
            && let Some(window) = self.stack.focused()
        {
            self.send(window.id(), &message);
        }
    }

    fn change_with_keys(&mut self, grab: &Grab, key: u32) {
        let step = self.stack.metrics().scale.of(KEY_STEP);
        if let Some((right, down)) = keys::arrow(key) {
            self.stack.nudge(grab, right * step, down * step);
        } else if is_enter(key) {
            self.pointer.release();
        } else if key == usage::ESCAPE {
            self.stack.cancel(grab);
            self.pointer.release();
        }
    }

    fn follow(&mut self, shortcut: Shortcut) {
        self.leave_panel();
        let focused = self.stack.focused().map(|window| window.id());
        let grab = |kind| focused.and_then(|window| self.stack.grab(window, kind));
        match (shortcut, focused) {
            (Shortcut::NextWindow, _) => self.stack.focus_next(),
            (Shortcut::PreviousWindow, _) => self.stack.focus_previous(),
            (Shortcut::Move, _) => {
                self.pointer.action = grab(GrabKind::Move).map_or(Action::None, Action::Keys);
            }
            (Shortcut::Resize, _) => {
                let grab = grab(GrabKind::Resize(Edges::LAST));
                self.pointer.action = grab.map_or(Action::None, Action::Keys);
            }
            (Shortcut::Close, Some(window)) => self.close(window),
            (Shortcut::Maximize, Some(window)) => self.stack.toggle_maximized(window),
            (Shortcut::Panel, _) => self.select_in_panel(Some(PanelItem::Terminal)),
            (Shortcut::Close | Shortcut::Maximize, None) => {}
        }
    }

    fn select_in_panel(&mut self, item: Option<PanelItem>) {
        if let Some(session) = &mut self.session {
            session.panel.select(&mut self.stack, item);
        }
    }

    fn leave_panel(&mut self) {
        if self.session.as_ref().is_some_and(|session| session.panel.selected().is_some()) {
            self.select_in_panel(None);
        }
    }

    fn press_in_panel(&mut self, item: PanelItem, event: &RawInputEvent) {
        let has_shift = event.modifiers & modifiers::SHIFT != 0;
        let is_forward = match event.code {
            usage::ESCAPE => return self.leave_panel(),
            key if is_enter(key) || key == usage::SPACE => {
                self.leave_panel();
                return self.activate(item);
            }
            usage::RIGHT => true,
            usage::LEFT => false,
            usage::TAB => !has_shift,
            _ => return,
        };
        if let Some(session) = &mut self.session {
            session.panel.step(&mut self.stack, is_forward);
        }
    }
}

fn shape_of(kind: GrabKind) -> PointerShape {
    match kind {
        GrabKind::Move => PointerShape::Arrow,
        GrabKind::Resize(edges) => edges.pointer_shape(),
    }
}
