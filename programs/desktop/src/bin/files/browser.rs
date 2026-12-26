//! The list of a folder with its buttons, and what is shown in front of it.

use crate::folder::{self, Item};
use crate::job::Job;
use crate::requests::Request;
use crate::viewer::Viewer;
use abi::{Error, modifiers};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;
use desktop::controls::{
    ButtonKind, CONTROL_HEIGHT, GAP, PADDING, button_width, draw_button, draw_ring,
};
use desktop::dialog::Dialog;
use desktop::list::List;
use desktop::window::{Event, Window};
use graphics::palette::{BONE, CONTROL, ERROR, FIELD, INK, MARROW, MUTED, PAPER};
use graphics::{Canvas, Rectangle, Scale, TextStyle};
use user::filesystem::current_directory;
use user::message;
use user::path::{join, last_name};
use user::system::clock;
use windows::keys::{is_enter, usage};

const PATH_HEIGHT: i32 = 36;
const ROW_HEIGHT: i32 = 28;
const BAR_HEIGHT: i32 = CONTROL_HEIGHT + 2 * PADDING;
const KIND_WIDTH: i32 = 80;
const SIZE_WIDTH: i32 = 88;
/// Rows for one step of the wheel.
const WHEEL_ROWS: isize = 3;
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// How long a job goes on before the window looks for input.
const WORK: Duration = Duration::from_millis(10);

/// What a button or a key does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Open,
    NewFolder,
    Rename,
    Copy,
    Move,
    Delete,
    Back,
    Cancel,
}

type Button = (Command, &'static str, ButtonKind);

const FOLDER_BUTTONS: &[Button] = &[
    (Command::Open, "Open", ButtonKind::Main),
    (Command::Move, "Move", ButtonKind::Other),
    (Command::Copy, "Copy", ButtonKind::Other),
    (Command::Rename, "Rename", ButtonKind::Other),
    (Command::NewFolder, "New Folder", ButtonKind::Other),
    (Command::Delete, "Delete", ButtonKind::Destructive),
];
const EMPTY_BUTTONS: &[Button] = &[(Command::NewFolder, "New Folder", ButtonKind::Main)];
const VIEWER_BUTTONS: &[Button] = &[(Command::Back, "Back", ButtonKind::Main)];
const WORK_BUTTONS: &[Button] = &[(Command::Cancel, "Cancel", ButtonKind::Main)];

/// Something that runs, and what to say about it.
struct Running {
    job: Job,
    text: String,
    /// The row that an error belongs to.
    name: String,
    /// Shown at the end, if this only cleans up after a job that failed.
    error: Option<Error>,
}

pub struct Browser {
    pub path: String,
    items: Vec<Item>,
    list: List,
    /// Counts the list, then the buttons.
    focus: usize,
    /// The name of an item, or nothing for the folder, and what is wrong with it.
    error: Option<(String, String)>,
    pub dialog: Option<(Request, Dialog)>,
    viewer: Option<(String, Viewer)>,
    running: Option<Running>,
    last_press: Option<(Duration, usize)>,
    bounds: Rectangle,
    scale: Scale,
}

struct Layout {
    path: Rectangle,
    header: Rectangle,
    rows: Rectangle,
    bar: Rectangle,
}

impl Browser {
    pub fn new() -> Self {
        let mut browser = Self {
            path: current_directory(),
            items: Vec::new(),
            list: List::default(),
            focus: 0,
            error: None,
            dialog: None,
            viewer: None,
            running: None,
            last_press: None,
            bounds: Rectangle::EMPTY,
            scale: Scale::ONE,
        };
        browser.refresh();
        browser
    }

    pub fn is_working(&self) -> bool {
        self.running.is_some()
    }

    pub fn selected(&self) -> Option<&Item> {
        self.items.get(self.list.selected)
    }

    /// Reads the folder again and stays at the same item.
    pub fn refresh(&mut self) {
        let name = self.selected().map(|item| item.name.clone());
        match folder::read(&self.path) {
            Ok(items) => self.items = items,
            Err(error) => {
                self.items.clear();
                self.fail(String::new(), error);
            }
        }
        self.resize();
        if let Some(name) = name {
            self.select(&name);
        }
    }

    pub fn select(&mut self, name: &str) {
        if let Some(row) = self.items.iter().position(|item| item.name == name) {
            self.list.select(row);
        }
    }

    pub fn fail(&mut self, name: String, error: Error) {
        self.error = Some((name, message::describe(error).into()));
    }

    fn go_to(&mut self, path: String) {
        self.path = path;
        self.error = None;
        self.items.clear();
        self.list = List::default();
        self.focus = 0;
        self.refresh();
    }

    fn go_up(&mut self) {
        if let Some(name) = last_name(&self.path).map(String::from) {
            let parent = self.path.rsplit_once('/').map_or("", |(parent, _)| parent);
            self.go_to(if parent.is_empty() { "/".into() } else { parent.into() });
            self.select(&name);
        }
    }

    fn open_selected(&mut self) {
        let Some(item) = self.selected() else {
            return;
        };
        let (name, is_folder) = (item.name.clone(), item.is_folder);
        let path = join(&self.path, &name);
        if is_folder {
            return self.go_to(path);
        }
        self.focus = 0;
        match Viewer::open(&path) {
            Ok(viewer) => {
                self.error = None;
                self.viewer = Some((path, viewer));
                self.resize();
            }
            Err(text) => self.error = Some((name, text)),
        }
    }

    pub fn start(&mut self, job: Job, text: String, name: String) {
        self.focus = 0;
        self.running = Some(Running { job, text, name, error: None });
    }

    /// Goes on with what runs, for a short time.
    pub fn work(&mut self, window: &mut Window) {
        let start = clock();
        while let Some(running) = &mut self.running
            && clock().saturating_sub(start) < WORK
        {
            match running.job.step() {
                Ok(false) => continue,
                Ok(true) => {
                    if let Some(Running { name, error: Some(error), .. }) = self.running.take() {
                        self.fail(name, error);
                    }
                }
                Err(error) => self.stop(Some(error)),
            }
            self.refresh();
            window.damage_all();
        }
    }

    /// Ends what runs and removes what it has left behind.
    fn stop(&mut self, error: Option<Error>) {
        let Some(running) = self.running.take() else {
            return;
        };
        // An error of the job itself says more than one of its cleaning up.
        let error = running.error.or(error);
        match running.job.clean_up() {
            Some(job) => {
                let text = "Cleaning Up".into();
                self.running = Some(Running { job, text, name: running.name, error });
            }
            None => {
                if let Some(error) = error {
                    self.fail(running.name, error);
                }
            }
        }
    }

    fn run(&mut self, command: Command) {
        match command {
            Command::Open => self.open_selected(),
            Command::Back => self.viewer = None,
            Command::Cancel => self.stop(None),
            Command::NewFolder => self.ask(Request::NewFolder),
            Command::Rename => self.ask(Request::Rename),
            Command::Copy => self.ask(Request::Copy),
            Command::Move => self.ask(Request::Move),
            Command::Delete => self.ask(Request::Delete),
        }
    }

    pub fn handle(&mut self, event: Event, window: &mut Window) -> Result<(), Error> {
        match event {
            Event::Pointer { .. } => return Ok(()),
            Event::Changed => {
                (self.bounds, self.scale) = (window.bounds(), window.scale());
                if window.is_focused() && !self.is_working() {
                    self.refresh();
                }
                self.resize();
            }
            Event::Key { usage: key, modifiers: held, character } => {
                self.press(key, held, character);
            }
            Event::Press { x, y } => self.click(x, y),
            Event::Wheel { steps } => {
                let rows = isize::try_from(steps).unwrap_or(0).saturating_mul(WHEEL_ROWS);
                match &mut self.viewer {
                    Some((_, viewer)) => viewer.scroll(rows),
                    None => self.list.scroll(rows),
                }
            }
            Event::Close => {}
        }
        window.damage_all();
        Ok(())
    }

    fn press(&mut self, key: u32, held: u32, character: u8) {
        let has_shift = held & modifiers::SHIFT != 0;
        if let Some((_, dialog)) = &mut self.dialog {
            let answer = dialog.press(key, character, has_shift);
            return self.answer(answer);
        }
        let buttons = self.buttons();
        let count = buttons.len() + 1;
        match key {
            usage::TAB => {
                self.focus = (self.focus + if has_shift { count - 1 } else { 1 }) % count;
            }
            key if (is_enter(key) || key == usage::SPACE) && self.focus > 0 => {
                if let Some((command, ..)) = buttons.get(self.focus - 1) {
                    self.run(*command);
                }
            }
            usage::ESCAPE if self.is_working() => self.run(Command::Cancel),
            _ if self.is_working() => {}
            usage::ESCAPE | usage::BACKSPACE if self.viewer.is_some() => self.run(Command::Back),
            usage::R if held & modifiers::CONTROL != 0 => {
                self.error = None;
                self.refresh();
            }
            _ => match &mut self.viewer {
                Some((_, viewer)) => viewer.press(key),
                None => self.press_in_list(key),
            },
        }
    }

    fn press_in_list(&mut self, key: u32) {
        match key {
            usage::BACKSPACE => self.go_up(),
            usage::F2 => self.run(Command::Rename),
            usage::F5 => self.run(Command::Copy),
            usage::F6 => self.run(Command::Move),
            usage::F7 => self.run(Command::NewFolder),
            usage::DELETE => self.run(Command::Delete),
            key if is_enter(key) => self.run(Command::Open),
            _ => {
                self.list.press(key);
            }
        }
    }

    fn click(&mut self, x: i32, y: i32) {
        if self.dialog.is_some() {
            let area = self.dialog_area();
            if let Some((_, dialog)) = &mut self.dialog {
                let answer = dialog.click(x - area.x(), y - area.y(), self.scale);
                self.answer(answer);
            }
            return;
        }
        let buttons = self.button_areas();
        if let Some(index) = buttons.iter().position(|(_, area)| area.contains(x, y)) {
            self.focus = index + 1;
            return self.run(buttons[index].0.0);
        }
        let rows = self.layout().rows;
        if self.is_working() || self.viewer.is_some() || !rows.contains(x, y) {
            return;
        }
        self.focus = 0;
        let row = (y - rows.y()) / self.scale.of(ROW_HEIGHT);
        let row = self.list.first + usize::try_from(row).unwrap_or_default();
        if row < self.items.len() {
            self.list.select(row);
            let now = clock();
            let last = self.last_press.replace((now, row));
            let is_double = last.is_some_and(|(time, before)| {
                before == row && now.saturating_sub(time) < DOUBLE_CLICK
            });
            if is_double {
                self.last_press = None;
                self.open_selected();
            }
        }
    }

    fn buttons(&self) -> &'static [Button] {
        if self.is_working() {
            WORK_BUTTONS
        } else if self.viewer.is_some() {
            VIEWER_BUTTONS
        } else if self.items.is_empty() {
            EMPTY_BUTTONS
        } else {
            FOLDER_BUTTONS
        }
    }

    fn layout(&self) -> Layout {
        let scale = self.scale;
        let (path, rest) = self.bounds.split_top(scale.of(PATH_HEIGHT));
        let (rest, bar) = rest.split_bottom(scale.of(BAR_HEIGHT));
        let (header, rows) = rest.split_top(scale.of(ROW_HEIGHT));
        let path = path.centered(path.width() - 2 * scale.of(PADDING), path.height());
        Layout { path, header, rows, bar }
    }

    /// The part for the text of the viewer.
    fn viewer_area(&self) -> Rectangle {
        let layout = self.layout();
        layout.header.joined(layout.rows)
    }

    fn resize(&mut self) {
        let rows = self.layout().rows;
        let visible = usize::try_from(rows.height() / self.scale.of(ROW_HEIGHT));
        self.list.resize(self.items.len(), visible.unwrap_or_default());
        let area = self.viewer_area();
        if let Some((_, viewer)) = &mut self.viewer {
            viewer.resize(area, self.scale);
        }
    }

    fn button_areas(&self) -> Vec<(&'static Button, Rectangle)> {
        let mut row = self.layout().bar.inset(self.scale.of(PADDING));
        let mut areas = Vec::new();
        for button in self.buttons() {
            let width = button_width(button.1, self.scale);
            if button.2 == ButtonKind::Destructive {
                areas.push((button, row.split_left(width).0));
            } else {
                let (others, area) = row.split_right(width);
                areas.push((button, area));
                row = others.split_right(self.scale.of(GAP)).0;
            }
        }
        areas
    }

    pub fn dialog_area(&self) -> Rectangle {
        let size = self.dialog.as_ref().map_or((0, 0), |(_, dialog)| dialog.size(self.scale));
        self.bounds.centered(size.0, size.1)
    }

    pub fn draw(&self, canvas: &Canvas, scale: Scale) {
        canvas.fill(canvas.bounds(), PAPER);
        let layout = self.layout();
        let path = self.viewer.as_ref().map_or(&self.path, |(path, _)| path);
        canvas.text_in(layout.path, path, TextStyle::bold(scale), INK);
        match &self.viewer {
            Some((_, viewer)) => viewer.draw(canvas, self.viewer_area(), scale),
            None => self.draw_list(canvas, &layout),
        }
        if let Some(running) = &self.running {
            let text = layout.bar.inset(scale.of(PADDING));
            canvas.text_in(text, &running.text, TextStyle::plain(scale), INK);
        }
        for (index, (button, area)) in self.button_areas().into_iter().enumerate() {
            let has_focus = self.focus == index + 1 && self.dialog.is_none();
            draw_button(canvas, area, button.1, button.2, scale, has_focus);
        }
        if let Some((_, dialog)) = &self.dialog {
            canvas.dim(canvas.bounds());
            let area = self.dialog_area();
            let canvas = canvas.part(area);
            dialog.draw(&canvas, scale);
        }
    }

    /// Splits a row into the places for name, kind and size.
    fn columns(&self, row: Rectangle) -> [Rectangle; 3] {
        let padding = self.scale.of(PADDING);
        let row = row.split_left(padding).1.split_right(padding).0;
        let (rest, size) = row.split_right(self.scale.of(SIZE_WIDTH));
        let (name, kind) = rest.split_right(self.scale.of(KIND_WIDTH));
        [name, kind, size]
    }

    fn draw_list(&self, canvas: &Canvas, layout: &Layout) {
        let scale = self.scale;
        let (plain, bold) = (TextStyle::plain(scale), TextStyle::bold(scale));
        canvas.fill(layout.header, CONTROL);
        let [name, kind, size] = self.columns(layout.header);
        canvas.text_in(name, "Name", bold, INK);
        canvas.text_in(kind, "Kind", bold, INK);
        draw_right(canvas, size, "Size", bold, INK);
        canvas.fill(layout.rows, FIELD);
        let canvas = &canvas.clipped(layout.rows);
        if let Some((_, text)) = self.error.as_ref().filter(|(name, _)| !self.has_item(name)) {
            let row = layout.rows.split_bottom(scale.of(ROW_HEIGHT)).1;
            canvas.text_in(self.columns(row)[0].joined(self.columns(row)[2]), text, plain, ERROR);
        } else if self.items.is_empty() {
            canvas.text_centered(layout.rows, "Empty Folder", plain, MUTED);
        }
        let mut rest = layout.rows;
        for (index, item) in self.items.iter().enumerate().skip(self.list.first) {
            let (row, below) = rest.split_top(scale.of(ROW_HEIGHT));
            if row.is_empty() {
                break;
            }
            rest = below;
            self.draw_item(canvas, row, item, index == self.list.selected);
        }
    }

    fn has_item(&self, name: &str) -> bool {
        self.items.iter().any(|item| item.name == name)
    }

    fn draw_item(&self, canvas: &Canvas, row: Rectangle, item: &Item, is_selected: bool) {
        let scale = self.scale;
        let has_focus = self.focus == 0 && self.dialog.is_none();
        let error = self.error.as_ref().filter(|(name, _)| *name == item.name);
        let (fill, color, faint) = match (is_selected, has_focus && error.is_none()) {
            (true, true) => (MARROW, BONE, BONE),
            (true, false) if error.is_none() => (CONTROL, INK, MUTED),
            _ => (FIELD, INK, MUTED),
        };
        canvas.fill(row, fill);
        if is_selected && error.is_some() {
            draw_ring(canvas, row.inset(scale.of(4)), scale);
        }
        let style = if is_selected { TextStyle::bold(scale) } else { TextStyle::plain(scale) };
        let [name, kind, size] = self.columns(row);
        if let Some((_, text)) = error {
            let text = format!("{}: {text}", item.name);
            return canvas.text_in(name.joined(size), &text, style, ERROR);
        }
        let shown = if item.is_folder { format!("{}/", item.name) } else { item.name.clone() };
        canvas.text_in(name.split_right(scale.of(GAP)).0, &shown, style, color);
        canvas.text_in(kind, item.kind(), style, faint);
        draw_right(canvas, size, &item.size_text(), style, faint);
    }
}

fn draw_right(
    canvas: &Canvas,
    area: Rectangle,
    text: &str,
    style: TextStyle,
    color: graphics::Color,
) {
    canvas.text_in(area.split_right(style.width(text)).1, text, style, color);
}
