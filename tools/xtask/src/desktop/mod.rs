//! Uses the desktop of the guest as a person does: looks at the screen, moves the mouse and types.

mod text;

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use crate::cases::BOOT_COMPLETE;
use crate::guest::{Guest, Progress};
use crate::ppm::{self, Image};
use crate::qmp::MouseButton;
use crate::serial;
pub use text::{Found, Frame};

/// For each wait. The guest is emulated on hosts that are not x86.
const TIME_LIMIT: Duration = Duration::from_secs(90);
/// Between two looks at the screen.
const PAUSE: Duration = Duration::from_millis(250);
/// Between two inputs, so that no queue of a device overflows.
const INPUT_PAUSE: Duration = Duration::from_millis(30);
/// The farthest that one packet of a mouse can tell.
const MOUSE_STEP: i32 = 100;
/// Farther than any screen is wide.
const TO_CORNER: i32 = 5000;

pub struct Desktop<'a> {
    pub guest: &'a mut Guest,
    /// For the captures.
    directory: PathBuf,
    pointer: Option<(i32, i32)>,
    boots: usize,
}

impl<'a> Desktop<'a> {
    pub fn new(guest: &'a mut Guest, directory: &Path) -> Self {
        Self { guest, directory: directory.to_owned(), pointer: None, boots: 1 }
    }

    /// Looks at the screen and keeps the picture under `name`.
    pub fn capture(&mut self, name: &str) -> Result<Image, String> {
        let path = self.directory.join(format!("{name}.ppm"));
        self.guest.qmp()?.screendump(&path)?;
        let bytes =
            fs::read(&path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        ppm::parse(&bytes)
    }

    /// Looks at the screen until `is_done` gives something.
    pub fn watch<T>(
        &mut self,
        what: &str,
        is_done: impl Fn(&Image) -> Option<T>,
    ) -> Result<T, String> {
        let deadline = Instant::now() + TIME_LIMIT;
        loop {
            let image = self.capture("latest")?;
            if let Some(result) = is_done(&image) {
                return Ok(result);
            }
            self.check_serial()?;
            if Instant::now() > deadline {
                return Err(format!("the screen never showed {what}, see latest.ppm"));
            }
            thread::sleep(PAUSE);
        }
    }

    /// Everything that has been on serial.
    pub fn serial(&mut self) -> Result<Vec<String>, String> {
        let mut lines = Vec::new();
        self.guest.wait_for_output(|raw| {
            lines = serial::finished_lines(raw);
            Progress::Done
        })?;
        Ok(lines)
    }

    fn check_serial(&mut self) -> Result<(), String> {
        match serial::first_failure(&self.serial()?) {
            Some(failure) => Err(format!("the guest reported {failure:?}")),
            None => Ok(()),
        }
    }

    pub fn wait_for(&mut self, text: &str) -> Result<Found, String> {
        self.watch(&format!("{text:?}"), |image| text::find(image, text).first().copied())
    }

    /// The place of `text` that is closest to the bottom, where the panel is.
    pub fn wait_for_lowest(&mut self, text: &str) -> Result<Found, String> {
        self.watch(&format!("{text:?}"), |image| {
            text::find(image, text).into_iter().max_by_key(|found| found.y)
        })
    }

    /// Presses the reset button of the machine. The old picture is gone when this returns.
    pub fn restart(&mut self) -> Result<(), String> {
        self.pointer = None;
        self.guest.qmp()?.reset()?;
        self.boots += 1;
        self.guest.wait_for_lines_with(BOOT_COMPLETE, self.boots)
    }

    pub fn wait_until_gone(&mut self, text: &str) -> Result<(), String> {
        self.watch(&format!("a picture without {text:?}"), |image| {
            text::find(image, text).is_empty().then_some(())
        })
    }

    /// Waits for the window with the focus to have this title, and returns where it is.
    pub fn wait_for_window(&mut self, title: &str) -> Result<Frame, String> {
        self.watch(&format!("a window {title:?} with the focus"), |image| {
            text::find_focused_window(image, title)
        })
    }

    /// Waits until the window is where `is_right` wants it.
    pub fn wait_for_frame(
        &mut self,
        title: &str,
        is_right: impl Fn(&Frame) -> bool,
    ) -> Result<Frame, String> {
        self.watch(&format!("the window {title:?} at its new place"), |image| {
            text::find_focused_window(image, title).filter(&is_right)
        })
    }

    /// Fails if `text` can be seen now.
    pub fn expect_hidden(&mut self, text: &str) -> Result<(), String> {
        let image = self.capture("latest")?;
        match text::find(&image, text).first() {
            Some(found) => Err(format!("{text:?} can be seen at {found:?}")),
            None => Ok(()),
        }
    }

    /// Moves the pointer. The first time it goes to the corner, because nobody knows where it is.
    pub fn move_to(&mut self, x: i32, y: i32) -> Result<(), String> {
        let (from_x, from_y) = match self.pointer {
            Some(position) => position,
            None => {
                self.move_by(-TO_CORNER, -TO_CORNER)?;
                (0, 0)
            }
        };
        self.move_by(x - from_x, y - from_y)?;
        self.pointer = Some((x, y));
        Ok(())
    }

    fn move_by(&mut self, right: i32, down: i32) -> Result<(), String> {
        let (mut right, mut down) = (right, down);
        while (right, down) != (0, 0) {
            let step = [right, down].map(|distance| distance.clamp(-MOUSE_STEP, MOUSE_STEP));
            self.guest.qmp()?.move_mouse(step[0], step[1])?;
            thread::sleep(INPUT_PAUSE);
            (right, down) = (right - step[0], down - step[1]);
        }
        Ok(())
    }

    pub fn button(&mut self, button: MouseButton, is_pressed: bool) -> Result<(), String> {
        self.guest.qmp()?.press_mouse_button(button, is_pressed)?;
        thread::sleep(INPUT_PAUSE);
        Ok(())
    }

    pub fn click(&mut self, x: i32, y: i32) -> Result<(), String> {
        self.move_to(x, y)?;
        self.button(MouseButton::Left, true)?;
        self.button(MouseButton::Left, false)
    }

    /// Waits for `text` and clicks on it.
    pub fn click_text(&mut self, text: &str) -> Result<(), String> {
        let (x, y) = self.wait_for(text)?.center();
        self.click(x, y)
    }

    pub fn double_click_text(&mut self, text: &str) -> Result<(), String> {
        self.click_text(text)?;
        self.button(MouseButton::Left, true)?;
        self.button(MouseButton::Left, false)
    }

    pub fn drag(&mut self, from: (i32, i32), to: (i32, i32)) -> Result<(), String> {
        self.move_to(from.0, from.1)?;
        self.button(MouseButton::Left, true)?;
        self.move_to(to.0, to.1)?;
        self.button(MouseButton::Left, false)
    }

    pub fn turn_wheel(&mut self, steps: i32) -> Result<(), String> {
        let button = if steps < 0 { MouseButton::WheelUp } else { MouseButton::WheelDown };
        for _ in 0..steps.abs() {
            self.button(button, true)?;
            self.button(button, false)?;
        }
        Ok(())
    }

    /// Presses keys named as in QEMU's `QKeyCode` in this order and releases them in reverse.
    pub fn press(&mut self, keys: &[&str]) -> Result<(), String> {
        let pressed = keys.iter().map(|key| (*key, true));
        let released = keys.iter().rev().map(|key| (*key, false));
        for event in pressed.chain(released) {
            self.guest.qmp()?.send_keys(&[event])?;
            thread::sleep(INPUT_PAUSE);
        }
        Ok(())
    }

    /// Types on a keyboard with the layout of the United States.
    pub fn type_text(&mut self, text: &str) -> Result<(), String> {
        for character in text.chars() {
            let (key, is_shifted) =
                key_for(character).ok_or_else(|| format!("no key gives {character:?}"))?;
            if is_shifted {
                self.press(&["shift", &key])?;
            } else {
                self.press(&[&key])?;
            }
        }
        Ok(())
    }

    pub fn enter(&mut self, line: &str) -> Result<(), String> {
        self.type_text(line)?;
        self.press(&["ret"])
    }
}

/// The key that gives a character, and whether it needs Shift.
fn key_for(character: char) -> Option<(String, bool)> {
    const PLAIN: &str = " -=[]\\;'`,./";
    const SHIFTED: &str = "\0_+{}|:\"~<>?";
    const NAMES: [&str; 12] = [
        "spc",
        "minus",
        "equal",
        "bracket_left",
        "bracket_right",
        "backslash",
        "semicolon",
        "apostrophe",
        "grave_accent",
        "comma",
        "dot",
        "slash",
    ];
    const SHIFTED_DIGITS: &str = ")!@#$%^&*(";
    match character {
        'a'..='z' | '0'..='9' => Some((character.to_string(), false)),
        'A'..='Z' => Some((character.to_ascii_lowercase().to_string(), true)),
        _ => {
            if let Some(digit) = SHIFTED_DIGITS.find(character) {
                return Some((digit.to_string(), true));
            }
            let find = |row: &str| row.find(character).and_then(|index| NAMES.get(index));
            let plain = find(PLAIN).map(|name| ((*name).to_owned(), false));
            plain.or_else(|| find(SHIFTED).map(|name| ((*name).to_owned(), true)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_give_their_characters() {
        let key = key_for;
        assert_eq!(key('a'), Some(("a".to_owned(), false)));
        assert_eq!(key('Z'), Some(("z".to_owned(), true)));
        assert_eq!(key('('), Some(("9".to_owned(), true)));
        assert_eq!(key('/'), Some(("slash".to_owned(), false)));
        assert_eq!(key('_'), Some(("minus".to_owned(), true)));
        assert_eq!(key('?'), Some(("slash".to_owned(), true)));
        assert_eq!(key('\n'), None);
        assert!((' '..='~').all(|character| key_for(character).is_some()));
    }
}
