//! The state of the desktop, and the loop that waits for input, programs and answers.

use crate::accounts::Question;
use crate::connection::Connection;
use crate::input::Pointer;
use crate::questions::Shown;
use crate::screen::Screen;
use crate::session::Session;
use abi::{Error, Readiness, limits};
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;
use graphics::{Canvas, Rectangle};
use user::error_line;
use user::message::describe;
use user::poll::{entry, poll};
use user::process::wait_any;
use user::system::{WaitLimit, clock};
use windows::{Broken, PanelItem, Request, Scene, Stack, Title, WindowId};

/// 60 frames in a second.
const FRAME: Duration = Duration::from_nanos(1_000_000_000 / 60);
/// How long a program has to close its window before it can be ended.
const CLOSING: Duration = Duration::from_secs(3);
/// Between two looks at whether programs that were ended are gone.
const ENDING: Duration = Duration::from_millis(20);
/// The display, the programs, and an answer.
const MOST_ENTRIES: usize = 1 + Stack::MOST_WINDOWS + 1;
const _: () = assert!(MOST_ENTRIES <= limits::POLL_ENTRIES);

pub struct Desktop {
    screen: Screen,
    pub stack: Stack,
    pub connections: Vec<Connection>,
    pub pointer: Pointer,
    pub dialog: Option<Shown>,
    pub question: Option<Question>,
    /// Who logs in or is logged in.
    pub name: String,
    pub session: Option<Session>,
    /// Programs without a window that haven't ended yet.
    ending: Vec<u64>,
    last_frame: Duration,
}

impl Desktop {
    pub fn new(screen: Screen) -> Result<Self, Error> {
        let metrics = screen.metrics;
        let mut stack = Stack::new(metrics);
        stack.damage.add(metrics.screen);
        Ok(Self {
            screen,
            stack,
            connections: Vec::new(),
            pointer: Pointer::new(metrics.screen),
            dialog: None,
            question: Some(Question::state()?),
            name: String::new(),
            session: None,
            ending: Vec::new(),
            last_frame: Duration::ZERO,
        })
    }

    pub fn run(&mut self) -> Result<(), Error> {
        loop {
            self.wait()?;
            self.read_input()?;
            self.read_answer();
            self.read_programs();
            self.reap()?;
            self.check_closing();
            self.update_programs();
            self.update_pointer_shape();
            if !self.stack.damage.is_empty() && self.until_frame().is_zero() {
                self.show()?;
            }
        }
    }

    fn until_frame(&self) -> Duration {
        (self.last_frame + FRAME).saturating_sub(clock())
    }

    /// Without damage or anything that ends, there is no limit.
    fn wait_limit(&self) -> WaitLimit {
        let frame = (!self.stack.damage.is_empty()).then(|| self.until_frame());
        let is_ending = self.session.as_ref().is_some_and(Session::is_ending);
        let ending = (is_ending || !self.ending.is_empty()).then_some(ENDING);
        let now = clock();
        let closing = self.connections.iter().filter_map(|connection| {
            let is_responding = self.stack.get(connection.window?)?.is_responding();
            let deadline = connection.asked_to_close? + CLOSING;
            is_responding.then(|| deadline.saturating_sub(now))
        });
        let limit = closing.chain(frame).chain(ending).min();
        limit.map_or(WaitLimit::Forever, WaitLimit::AtMost)
    }

    fn focused(&self) -> Option<WindowId> {
        self.stack.focused().map(|window| window.id())
    }

    fn wait(&self) -> Result<(), Error> {
        let display = entry(self.screen.display.descriptor(), Readiness::READABLE);
        let mut entries = Vec::with_capacity(MOST_ENTRIES);
        entries.push(display);
        entries.extend(self.connections.iter().map(|connection| {
            let size = connection.window.and_then(|window| self.content_size(window));
            connection.poll_entry(size, connection.window == self.focused())
        }));
        entries.extend(self.question.as_ref().map(Question::poll_entry));
        poll(&mut entries, self.wait_limit()).map(drop)
    }

    fn content_size(&self, window: WindowId) -> Option<(i32, i32)> {
        self.stack.content(window).map(|content| (content.width(), content.height()))
    }

    fn read_input(&mut self) -> Result<(), Error> {
        let mut events = [abi::RawInputEvent::default(); limits::INPUT_EVENTS];
        for event in self.screen.display.read_input(&mut events)? {
            self.handle_input(event);
        }
        self.finish_motion();
        Ok(())
    }

    fn read_answer(&mut self) {
        let Some(question) = &mut self.question else {
            return;
        };
        let is_ready = poll(&mut [question.poll_entry()], WaitLimit::AtMost(Duration::ZERO));
        if is_ready.is_ok_and(|count| count > 0)
            && let Some(answer) = question.read()
        {
            self.question = None;
            self.finish_login(answer);
        }
    }

    fn read_programs(&mut self) {
        let mut broken = Vec::new();
        for connection in &mut self.connections {
            let stack = &mut self.stack;
            let result =
                connection.receive(|connection, request| apply(stack, connection, request));
            if result.is_err() {
                broken.push(connection.process);
            }
        }
        for process in broken {
            self.disconnect(process);
        }
    }

    /// Takes the window of a program away and ends the program.
    fn disconnect(&mut self, process: u64) {
        let index = self.connections.iter().position(|one| one.process == process);
        if let Some(index) = index {
            let connection = self.connections.remove(index);
            if let Some(window) = connection.window {
                self.stack.close(window);
            }
            // It may have ended by itself.
            if let Err(error) = connection.end()
                && error != Error::NoSuchProcess
            {
                error_line!("desktop: process {process}: {}", describe(error));
            }
            self.ending.push(process);
        }
    }

    pub fn close_window(&mut self, window: WindowId) {
        let found = self.connections.iter().find(|one| one.window == Some(window));
        if let Some(process) = found.map(|connection| connection.process) {
            self.disconnect(process);
        }
    }

    /// Takes the status of all children that have ended.
    fn reap(&mut self) -> Result<(), Error> {
        loop {
            match wait_any(WaitLimit::AtMost(Duration::ZERO)) {
                Ok(Some((process, _))) => {
                    self.ending.retain(|&one| one != process);
                    if self.session.as_ref().is_some_and(|session| session.process == process) {
                        self.log_out();
                    }
                }
                Ok(None) | Err(Error::NoSuchChild) => break,
                Err(error) => return Err(error),
            }
        }
        let has_ended = match &self.session {
            Some(session) if session.is_ending() => session.has_ended()?,
            _ => false,
        };
        if has_ended {
            self.session = None;
            self.name.clear();
            user::filesystem::set_current_directory("/")?;
            self.ask_for_login(false);
        }
        Ok(())
    }

    fn check_closing(&mut self) {
        let now = clock();
        for connection in &self.connections {
            let is_late =
                connection.asked_to_close.is_some_and(|asked| now.saturating_sub(asked) >= CLOSING);
            if let Some(window) = connection.window.filter(|_| is_late)
                && self.stack.get(window).is_some_and(|window| window.is_responding())
            {
                self.stack.set_responding(window, false);
            }
        }
    }

    fn update_programs(&mut self) {
        let focused = self.focused();
        let scale = self.stack.metrics().scale;
        for connection in &mut self.connections {
            let content = connection.window.and_then(|window| self.stack.content(window));
            let size = content.map(|content| (content.width(), content.height()));
            connection.update(size, scale, connection.window == focused);
        }
    }

    fn show(&mut self) -> Result<(), Error> {
        let damage = core::mem::take(&mut self.stack.damage);
        let connections = &self.connections;
        let surfaces = |window: WindowId| -> Option<Canvas<'_>> {
            connections.iter().find(|one| one.window == Some(window))?.canvas()
        };
        let dialog = self.dialog.as_ref().and_then(|shown| {
            shown.canvas().map(|canvas| (canvas, shown.area.x(), shown.area.y()))
        });
        let scene = Scene {
            stack: &self.stack,
            surfaces: &surfaces,
            panel: self.session.as_ref().map(|session| &session.panel),
            dialog,
            pointer: Some(self.pointer.shape_and_place()),
        };
        self.screen.show(&scene, &damage)?;
        self.last_frame = clock();
        self.connections.iter_mut().for_each(Connection::finish_frame);
        Ok(())
    }

    pub fn log_in(&mut self, user: u32) {
        match Session::start(&self.name, user) {
            Ok(session) => {
                self.session = Some(session);
                self.dismiss();
            }
            Err(error) => {
                self.ask_for_login(false);
                self.tell("Can't Log In", describe(error));
            }
        }
    }

    pub fn log_out(&mut self) {
        self.dialog = None;
        self.pointer.release();
        if let Some(session) = &mut self.session {
            session.end();
        }
        for connection in core::mem::take(&mut self.connections) {
            if let Some(window) = connection.window {
                self.stack.close(window);
            }
            self.ending.push(connection.process);
        }
    }

    /// Does what an item of the panel is for.
    pub fn activate(&mut self, item: PanelItem) {
        let program = match item {
            PanelItem::Window(window) => return self.stack.focus(window),
            PanelItem::LogOut => return self.ask_to_log_out(),
            PanelItem::Terminal => "terminal",
            PanelItem::Files => "files",
        };
        let Some(session) = self.session.as_ref().filter(|session| !session.is_ending()) else {
            return;
        };
        if self.connections.len() >= Stack::MOST_WINDOWS {
            return self.tell("Can't Open", "Close another window first");
        }
        match session.open(program) {
            Ok((process, channel)) => self.connections.push(Connection::new(process, channel)),
            Err(error) => self.tell("Can't Open", describe(error)),
        }
    }
}

/// Changes the window as its program asks.
fn apply(stack: &mut Stack, connection: &mut Connection, request: Request) -> Result<(), Broken> {
    match (request, connection.window) {
        (Request::Open { title, width, height, minimum_width, minimum_height }, _) => {
            let scale = stack.metrics().scale;
            let size = (scale.of(width), scale.of(height));
            let minimum = (scale.of(minimum_width), scale.of(minimum_height));
            connection.window = Some(stack.open(title, size, minimum).ok_or(Broken)?);
        }
        (Request::Surface { .. }, Some(window)) => {
            // The pixels before were those of another size.
            stack.damage_content(window, Rectangle::new(0, 0, i32::MAX, i32::MAX));
        }
        (Request::Damage { area, .. }, Some(window)) => stack.damage_content(window, area),
        (Request::Title(title), Some(window)) => set_title(stack, window, title),
        (Request::Pointer(shape), _) => connection.shape = shape,
        (_, None) => return Err(Broken),
    }
    Ok(())
}

fn set_title(stack: &mut Stack, window: WindowId, title: Title) {
    if stack.get(window).is_some_and(|window| *window.title() != title) {
        stack.set_title(window, title);
    }
}
