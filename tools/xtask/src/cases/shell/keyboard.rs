//! The shell on the keyboard and the screen.

use super::super::input::KEYS;
use super::super::{SCREEN_COMPLETE, boot_case};
use crate::evidence::Evidence;
use crate::guest::Guest;
use crate::guest::session::Session;
use crate::harness::TestCase;
use crate::rig::Rig;

const SHIFT: &str = "shift";
const CONTROL: &str = "ctrl";

/// All rows of the screen after the boot.
const SCREEN: &[&str] = &[
    "/$ echo \"Hello, World!\" > /File_1; cat < File_1 | wc -w",
    "2",
    "/$ echo abcd",
    "abcd",
    "/$ echo a-b-c",
    "a-b-c",
    "/$ pwd",
    "/",
    "/$ echo a-b-c",
    "a-b-c",
    "/$ cat",
    "typed",
    "typed",
    "^C",
    "/$ never^C",
    "/$ echo $?",
    "130",
    "/$",
];

pub const ALL: &[TestCase] = &[
    TestCase {
        machine: "q35,usb=off",
        rig: Some(|_| Ok(Box::new(Keyboard { arguments: &[] }))),
        ..boot_case("shell-keyboard-ps2", check_screen)
    },
    TestCase {
        machine: "q35,usb=off,i8042=off",
        rig: Some(|_| {
            let arguments = &["-device", "qemu-xhci", "-device", "usb-kbd,id=keyboard"];
            Ok(Box::new(Keyboard { arguments }))
        }),
        ..boot_case("shell-keyboard-usb", check_screen)
    },
];

struct Keyboard {
    arguments: &'static [&'static str],
}

impl Rig for Keyboard {
    fn arguments(&self) -> Result<Vec<String>, String> {
        Ok(self.arguments.iter().map(|&argument| argument.to_owned()).collect())
    }

    fn exercise(&mut self, guest: &mut Guest) -> Result<(), String> {
        let session = &mut Session::start(guest)?;
        enter(guest, session, "echo \"Hello, World!\" > /File_1; cat < File_1 | wc -w", "2\n/$ ")?;

        type_text(guest, session, "echo abcX")?;
        edit(guest, session, &["backspace"])?;
        enter(guest, session, "d", "abcd\n/$ ")?;

        type_text(guest, session, "echo a-c")?;
        edit(guest, session, &["left"])?;
        type_one(guest, 'b')?;
        session.wait_for_change(guest)?;
        type_one(guest, '-')?;
        session.wait_for_change(guest)?;
        press(guest, None, "ret")?;
        session.expect_end(guest, "a-b-c\n/$ ")?;

        enter(guest, session, "pwd", "/\n/$ ")?;
        edit(guest, session, &["up", "up", "up", "down"])?;
        press(guest, None, "ret")?;
        session.expect_end(guest, "\na-b-c\n/$ ")?;

        enter(guest, session, "cat", "")?;
        enter(guest, session, "typed", "typed\n")?;
        press(guest, Some(CONTROL), "c")?;
        session.expect(guest, "^C\n/$ ")?;
        type_text(guest, session, "never")?;
        press(guest, Some(CONTROL), "c")?;
        session.expect(guest, "^C\n/$ ")?;
        enter(guest, session, "echo $?", "130\n/$ ")
    }
}

/// Presses and releases a key.
fn press(guest: &mut Guest, modifier: Option<&str>, key: &str) -> Result<(), String> {
    let mut events = vec![(key, true), (key, false)];
    if let Some(modifier) = modifier {
        events.insert(0, (modifier, true));
        events.push((modifier, false));
    }
    guest.qmp()?.send_keys(&events)
}

fn type_one(guest: &mut Guest, character: char) -> Result<(), String> {
    if character.is_ascii_alphanumeric() {
        let modifier = character.is_ascii_uppercase().then_some(SHIFT);
        return press(guest, modifier, &character.to_ascii_lowercase().to_string());
    }
    // `$` is on a key that the other cases don't press.
    if character == '$' {
        return press(guest, Some(SHIFT), "4");
    }
    let key = KEYS.iter().find_map(|&(key, _, typed)| match typed {
        Some((plain, _)) if plain == character => Some((None, key)),
        Some((_, shifted)) if shifted == character => Some((Some(SHIFT), key)),
        _ => None,
    });
    let (modifier, key) = key.ok_or_else(|| format!("no key types {character:?}"))?;
    press(guest, modifier, key)
}

/// Types text at the end of the line. Each character is shown before the next key is pressed,
/// because a keyboard holds only a few keys.
fn type_text(guest: &mut Guest, session: &mut Session, text: &str) -> Result<(), String> {
    for character in text.chars() {
        type_one(guest, character)?;
        session.expect(guest, &character.to_string())?;
    }
    Ok(())
}

fn enter(guest: &mut Guest, session: &mut Session, line: &str, answer: &str) -> Result<(), String> {
    type_text(guest, session, line)?;
    press(guest, None, "ret")?;
    session.expect(guest, &format!("\n{answer}"))
}

fn edit(guest: &mut Guest, session: &mut Session, keys: &[&str]) -> Result<(), String> {
    for key in keys {
        press(guest, None, key)?;
        session.wait_for_change(guest)?;
    }
    Ok(())
}

fn check_screen(evidence: &Evidence) -> Result<(), String> {
    let start = evidence.screen.iter().position(|line| line == SCREEN_COMPLETE);
    let start = start.ok_or_else(|| format!("no screen line is {SCREEN_COMPLETE:?}"))?;
    let end = evidence.screen.iter().rposition(|line| !line.is_empty()).map_or(0, |row| row + 1);
    let rows = &evidence.screen[(start + 1).min(end)..end];
    if rows == SCREEN { Ok(()) } else { Err(format!("after the boot the screen shows {rows:#?}")) }
}
