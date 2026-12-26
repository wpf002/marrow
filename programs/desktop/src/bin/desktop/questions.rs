//! The login and the other dialogs of the desktop.

use crate::accounts::{Answer as AccountAnswer, Question};
use crate::state::Desktop;
use abi::{Error, limits};
use alloc::format;
use alloc::string::String;
use desktop::controls::ButtonKind;
use desktop::dialog::{Answer, Dialog};
use desktop::field::Field;
use desktop::pixels::Pixels;
use graphics::{Canvas, Rectangle, Scale};
use user::{error_line, message};
use windows::WindowId;

const LONGEST_NAME: usize = 32;
const LONGEST_PASSWORD: usize = 128;
const NAME: usize = 0;
const PASSWORD: usize = 1;
const REPEATED: usize = 2;
const CHECKING: &str = "Checking";
const _: () = assert!(LONGEST_NAME + LONGEST_PASSWORD < limits::ARGUMENT_BYTES);

/// What a dialog is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    LogIn {
        is_new: bool,
    },
    LogOut,
    EndProgram(WindowId),
    /// Only says something.
    Notice,
}

/// A dialog with its pixels, which are drawn again only when it changes.
pub struct Shown {
    pub purpose: Purpose,
    dialog: Dialog,
    pub area: Rectangle,
    scale: Scale,
    pixels: Pixels,
}

impl Shown {
    fn new(
        purpose: Purpose,
        dialog: Dialog,
        screen: Rectangle,
        scale: Scale,
    ) -> Result<Self, Error> {
        let (width, height) = dialog.size(scale);
        let area = screen.centered(width, height);
        let pixels = Pixels::new((width, height))?;
        let shown = Self { purpose, dialog, area, scale, pixels };
        shown.draw();
        Ok(shown)
    }

    pub fn canvas(&self) -> Option<Canvas<'_>> {
        self.pixels.canvas()
    }

    fn draw(&self) {
        if let Some(canvas) = self.canvas() {
            self.dialog.draw(&canvas, self.scale);
        }
    }

    pub fn is_field(&self, x: i32, y: i32) -> bool {
        self.dialog.is_field(x - self.area.x(), y - self.area.y(), self.scale)
    }

    pub fn press(&mut self, key: u32, character: u8, has_shift: bool) -> Answer {
        let answer = self.dialog.press(key, character, has_shift);
        self.draw();
        answer
    }

    pub fn click(&mut self, x: i32, y: i32) -> Answer {
        let answer = self.dialog.click(x - self.area.x(), y - self.area.y(), self.scale);
        self.draw();
        answer
    }
}

fn login_dialog(is_new: bool) -> Dialog {
    let (heading, message, button) = if is_new {
        ("Create Account", "The first account is an administrator", "Create")
    } else {
        ("MarrowOS", "", "Log In")
    };
    let dialog = Dialog::new(heading)
        .message(message)
        .field("Name", Field::new("", LONGEST_NAME))
        .field("Password", Field::secret(LONGEST_PASSWORD));
    let dialog = if is_new {
        dialog.field("Repeat Password", Field::secret(LONGEST_PASSWORD))
    } else {
        dialog
    };
    dialog.button(button, ButtonKind::Main)
}

impl Desktop {
    pub fn ask(&mut self, purpose: Purpose, dialog: Dialog) {
        let metrics = self.stack.metrics();
        match Shown::new(purpose, dialog, metrics.screen, metrics.scale) {
            Ok(shown) => self.dialog = Some(shown),
            Err(error) => error_line!("desktop: a dialog: {}", message::describe(error)),
        }
        // What is behind it becomes darker.
        self.stack.damage.add(metrics.screen);
    }

    pub fn dismiss(&mut self) {
        self.dialog = None;
        self.stack.damage.add(self.stack.metrics().screen);
    }

    pub fn ask_for_login(&mut self, is_new: bool) {
        self.ask(Purpose::LogIn { is_new }, login_dialog(is_new));
    }

    pub fn ask_to_log_out(&mut self) {
        let text = match self.stack.windows().len() {
            0 => return self.log_out(),
            1 => String::from("1 window is open"),
            count => format!("{count} windows are open"),
        };
        let dialog = Dialog::new("Log Out?")
            .message(text)
            .button("Log Out", ButtonKind::Main)
            .button("Cancel", ButtonKind::Other);
        self.ask(Purpose::LogOut, dialog);
    }

    pub fn ask_to_end(&mut self, window: WindowId) {
        let title = self.stack.get(window).map_or("", |window| window.title().as_str());
        let dialog = Dialog::new("End Program?")
            .message(format!("{title} is not responding"))
            .button("Wait", ButtonKind::Main)
            .button("End Program", ButtonKind::Destructive);
        self.ask(Purpose::EndProgram(window), dialog);
    }

    pub fn tell(&mut self, heading: &str, error: Error) {
        let dialog =
            Dialog::new(heading).message(message::describe(error)).button("OK", ButtonKind::Main);
        self.ask(Purpose::Notice, dialog);
    }

    /// Does what the user has chosen.
    pub fn answer(&mut self, answer: Answer) {
        let Some(shown) = &self.dialog else {
            return;
        };
        self.stack.damage.add(shown.area);
        match (shown.purpose, answer) {
            (_, Answer::None) => {}
            (Purpose::LogIn { is_new }, Answer::Pressed(_)) => self.try_login(is_new),
            (Purpose::LogIn { .. }, Answer::Dismissed) => {}
            (Purpose::LogOut, Answer::Pressed(0)) => {
                self.dismiss();
                self.log_out();
            }
            (Purpose::EndProgram(window), Answer::Pressed(1)) => {
                self.dismiss();
                self.close_window(window);
            }
            _ => self.dismiss(),
        }
    }

    fn change_dialog(&mut self, action: impl FnOnce(&mut Dialog)) {
        if let Some(shown) = &mut self.dialog {
            action(&mut shown.dialog);
            shown.draw();
            self.stack.damage.add(shown.area);
        }
    }

    fn try_login(&mut self, is_new: bool) {
        let Some(shown) = &mut self.dialog else {
            return;
        };
        let dialog = &mut shown.dialog;
        dialog.clear_errors();
        let (name, password) = (dialog.text(NAME), dialog.text(PASSWORD));
        let problem = if name.is_empty() {
            Some((NAME, "Enter a name"))
        } else if password.is_empty() {
            Some((PASSWORD, "Enter a password"))
        } else if is_new && password != dialog.text(REPEATED) {
            Some((REPEATED, "Enter the same password again"))
        } else {
            None
        };
        if let Some((field, text)) = problem {
            return self.change_dialog(|dialog| dialog.set_error(field, text));
        }
        self.name = name.into();
        match Question::log_in(name, password, is_new) {
            Ok(question) => {
                self.question = Some(question);
                self.change_dialog(|dialog| dialog.set_busy(Some(CHECKING)));
            }
            Err(error) => {
                let text = message::describe(error);
                self.change_dialog(|dialog| dialog.set_error(PASSWORD, text));
            }
        }
    }

    /// Takes the answer of `/bin/authenticate`.
    pub fn finish_login(&mut self, answer: AccountAnswer) {
        let (field, text) = match answer {
            AccountAnswer::New => return self.ask_for_login(true),
            AccountAnswer::Ready => return self.ask_for_login(false),
            AccountAnswer::User(user) => return self.log_in(user),
            AccountAnswer::Wrong => (PASSWORD, "Wrong name or password"),
            AccountAnswer::Exists => (NAME, "Choose another name, this one is taken"),
            AccountAnswer::BadName => (NAME, "Use a-z, 0-9, - and _, with a letter first"),
            AccountAnswer::BadPassword => (PASSWORD, "Use 8 to 128 characters"),
            AccountAnswer::Busy => (PASSWORD, "Accounts are being changed, try again"),
            AccountAnswer::Failed => (PASSWORD, "Can't check the password, try again"),
        };
        if self.dialog.is_none() {
            // The question was only whether there are accounts.
            self.ask_for_login(false);
        }
        self.change_dialog(|dialog| {
            dialog.set_busy(None);
            dialog.wipe(PASSWORD);
            dialog.wipe(REPEATED);
            dialog.set_error(field, text);
        });
    }
}
