//! The cases for keyboards. The host types a script, and the guest must log exactly that.

mod lights;

use std::cell::Cell;
use std::fs::File;
use std::path::Path;
use std::thread;
use std::time::Duration;

use super::{DEFAULT_MEMORY, LARGE_MEMORY, check_case};
use lights::Lights;

use crate::evidence::Evidence;
use crate::guest::{Guest, Progress};
use crate::harness::{Expectation, TestCase};
use crate::qemu::option_value;
use crate::rig::{BuildRig, Rig};
use crate::serial;

/// The lines and the last two keys are mirrored in `kernel/src/guest_tests/input.rs`.
const READY: &str = "[test] keys: ready";
const KEY_PREFIX: &str = "[test] key ";
const LAST_KEY: &str = "f12";

const KEYS_PASSED: &str = "[info] test passed: keys";
const KEYS_UNDER_LOAD_PASSED: &str = "[info] test passed: keys-under-load";

/// The keys sent at once. More would not fit into the 16 bytes that QEMU's PS/2 keyboard buffers.
const BURST: usize = 5;

/// QEMU's name, the kernel's name, and what the key types without and with shift.
pub(super) type Key = (&'static str, &'static str, Option<(char, char)>);

pub(super) const KEYS: &[Key] = &[
    ("a", "A", Some(('a', 'A'))),
    ("e", "E", Some(('e', 'E'))),
    ("h", "H", Some(('h', 'H'))),
    ("l", "L", Some(('l', 'L'))),
    ("m", "M", Some(('m', 'M'))),
    ("o", "O", Some(('o', 'O'))),
    ("q", "Q", Some(('q', 'Q'))),
    ("z", "Z", Some(('z', 'Z'))),
    ("1", "Digit1", Some(('1', '!'))),
    ("0", "Digit0", Some(('0', ')'))),
    ("minus", "Minus", Some(('-', '_'))),
    ("equal", "Equal", Some(('=', '+'))),
    ("bracket_left", "LeftBracket", Some(('[', '{'))),
    ("bracket_right", "RightBracket", Some((']', '}'))),
    ("backslash", "Backslash", Some(('\\', '|'))),
    ("semicolon", "Semicolon", Some((';', ':'))),
    ("apostrophe", "Quote", Some(('\'', '"'))),
    ("grave_accent", "Backquote", Some(('`', '~'))),
    ("comma", "Comma", Some((',', '<'))),
    ("dot", "Period", Some(('.', '>'))),
    ("slash", "Slash", Some(('/', '?'))),
    ("less", "ExtraBackslash", Some(('\\', '|'))),
    ("spc", "Space", Some((' ', ' '))),
    ("ret", "Enter", Some(('\n', '\n'))),
    ("tab", "Tab", Some(('\t', '\t'))),
    ("backspace", "Backspace", Some(('\u{8}', '\u{8}'))),
    ("esc", "Escape", Some(('\u{1b}', '\u{1b}'))),
    ("f1", "F1", None),
    ("f10", "F10", None),
    ("f11", "F11", None),
    ("f12", "F12", None),
    ("print", "PrintScreen", None),
    ("scroll_lock", "ScrollLock", None),
    ("pause", "Pause", None),
    ("insert", "Insert", None),
    ("home", "Home", None),
    ("pgup", "PageUp", None),
    ("delete", "Delete", None),
    ("end", "End", None),
    ("pgdn", "PageDown", None),
    ("right", "Right", None),
    ("left", "Left", None),
    ("down", "Down", None),
    ("up", "Up", None),
    ("num_lock", "NumLock", None),
    ("kp_divide", "KeypadDivide", Some(('/', '/'))),
    ("kp_multiply", "KeypadMultiply", Some(('*', '*'))),
    ("kp_subtract", "KeypadSubtract", Some(('-', '-'))),
    ("kp_add", "KeypadAdd", Some(('+', '+'))),
    ("kp_enter", "KeypadEnter", Some(('\n', '\n'))),
    ("kp_1", "Keypad1", Some(('1', '1'))),
    ("kp_0", "Keypad0", Some(('0', '0'))),
    ("kp_decimal", "KeypadDecimal", Some(('.', '.'))),
    ("compose", "Menu", None),
    ("caps_lock", "CapsLock", None),
];

/// In the order in which the kernel names them, which is also the order of their usage ids.
const MODIFIERS: &[(&str, &str)] = &[
    ("ctrl", "LeftControl"),
    ("shift", "LeftShift"),
    ("alt", "LeftAlt"),
    ("meta_l", "LeftSuper"),
    ("ctrl_r", "RightControl"),
    ("shift_r", "RightShift"),
    ("alt_r", "RightAlt"),
    ("meta_r", "RightSuper"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Key(&'static str, bool),
    /// Removes the keyboard. The guest must release what is still held.
    Unplug,
    Plug,
    /// Plugs a keyboard and removes it after so many milliseconds, while the guest sets it up.
    PlugBriefly(u64),
    /// Plugs and removes a keyboard at one port in quick succession, and leaves it there at last.
    Flap,
}

pub const ALL: &[TestCase] = &[
    TestCase {
        machine: "q35,usb=off",
        rig: Some(|_| typist(&[], None, all_keys())),
        ..typing_case("ps2", "keys", KEYS_PASSED, |evidence| check_typed(evidence, &all_keys()))
    },
    TestCase {
        machine: "q35,usb=off",
        rig: Some(|_| typist(&[], None, fast_typing())),
        ..typing_case("ps2-under-load", "keys-under-load", KEYS_UNDER_LOAD_PASSED, |evidence| {
            check_typed(evidence, &fast_typing())
        })
    },
    usb_case(
        "usb",
        "keys",
        KEYS_PASSED,
        |_| usb_typist(QEMU_CONTROLLER, all_keys()),
        |evidence| check_typed(evidence, &all_keys()),
    ),
    // The guest leaves no memory below 4 GiB to the driver.
    TestCase {
        memory: LARGE_MEMORY,
        ..usb_case(
            "usb-6g",
            "keys-high",
            "[info] test passed: keys-high",
            |_| usb_typist(QEMU_CONTROLLER, all_keys()),
            |evidence| check_typed(evidence, &all_keys()),
        )
    },
    TestCase {
        machine: "q35,usb=off",
        rig: Some(|directory| Lights::build(directory, false)),
        ..typing_case("ps2-lights", "keys", KEYS_PASSED, |_| Ok(()))
    },
    usb_case(
        "usb-lights",
        "keys",
        KEYS_PASSED,
        |directory| Lights::build(directory, true),
        |_| Ok(()),
    ),
    // Full speed, another controller, and devices that the driver must leave alone.
    usb_case("usb-among-others", "keys", KEYS_PASSED, among_others, |evidence| {
        check_typed(evidence, &fast_typing())?;
        check_others(evidence)
    }),
    usb_case(
        "usb-under-load",
        "keys-under-load",
        KEYS_UNDER_LOAD_PASSED,
        |_| usb_typist(QEMU_CONTROLLER, fast_typing()),
        |evidence| check_typed(evidence, &fast_typing()),
    ),
    usb_case(
        "usb-replug",
        "keys",
        KEYS_PASSED,
        |_| usb_typist(QEMU_CONTROLLER, replugging()),
        |evidence| {
            check_typed(evidence, &replugging())?;
            check_memory(evidence)
        },
    ),
    TestCase {
        warnings: &[LOSSES_WARNING],
        ..usb_case(
            "usb-flapping",
            "keys",
            KEYS_PASSED,
            |_| usb_typist(QEMU_CONTROLLER, flapping()),
            |evidence| {
                check_typed(evidence, &flapping())?;
                check_one_rest(evidence)
            },
        )
    },
];

/// QEMU's first port is the guest's fifth, after those for USB 3.
const LOSSES_WARNING: &str = "USB port 5: the connection doesn't last";

const QEMU_CONTROLLER: &[&str] = &["-device", "qemu-xhci", "-device", "usb-kbd,id=keyboard"];
/// Keys that type only with Num Lock or Shift.
const KEYPAD_WITH_TWO_MEANINGS: &[&str] = &["kp_1", "kp_0", "kp_decimal"];
/// How the line starts that the guest logs for each USB keyboard.
const USB_KEYBOARD_LINE: &str = "[info] USB keyboard ";
const OTHER_DEVICES: usize = 3;

/// Without a PS/2 controller, because QEMU gives keys to only one keyboard.
const fn usb_case(
    name: &'static str,
    guest_test: &'static str,
    passed: &'static str,
    rig: BuildRig,
    check: fn(&Evidence) -> Result<(), String>,
) -> TestCase {
    TestCase {
        machine: "q35,usb=off,i8042=off",
        rig: Some(rig),
        ..typing_case(name, guest_test, passed, check)
    }
}

fn usb_typist(arguments: &[&str], steps: Vec<Step>) -> Result<Box<dyn Rig>, String> {
    typist(arguments, Some(USB_KEYBOARD_LINE), steps)
}

fn among_others(directory: &Path) -> Result<Box<dyn Rig>, String> {
    let disk = directory.join("stick.img");
    File::create(&disk)
        .and_then(|file| file.set_len(1 << 20))
        .map_err(|error| format!("cannot create {}: {error}", disk.display()))?;
    let drive = format!("if=none,id=stick,format=raw,file={}", option_value(&disk)?);
    let arguments = [
        "-device",
        "nec-usb-xhci,p2=8,p3=8",
        "-drive",
        &drive,
        "-device",
        "usb-storage,drive=stick",
        "-device",
        "usb-tablet",
        "-device",
        "usb-hub",
        "-device",
        "usb-mouse",
        "-device",
        "usb-kbd,usb_version=1",
    ];
    usb_typist(&arguments, fast_typing())
}

fn check_others(evidence: &Evidence) -> Result<(), String> {
    let is_other =
        |line: &&String| line.starts_with("[info] USB device ") && line.ends_with(" has no driver");
    let count = evidence.serial.iter().filter(is_other).count();
    if count == OTHER_DEVICES {
        Ok(())
    } else {
        Err(format!("the guest found {count} other USB devices, not {OTHER_DEVICES}"))
    }
}

/// The warning comes once if the pauses get longer, and again and again if they start anew.
fn check_one_rest(evidence: &Evidence) -> Result<(), String> {
    let count = evidence.serial.iter().filter(|line| line.contains(LOSSES_WARNING)).count();
    if count == 1 { Ok(()) } else { Err(format!("the guest began to pause {count} times")) }
}

/// The guest must have the same memory free each time that the same devices are plugged in.
fn check_memory(evidence: &Evidence) -> Result<(), String> {
    let reports: Vec<&String> = evidence
        .serial
        .iter()
        .filter(|line| line.starts_with("[test] keys: ") && *line != READY)
        .collect();
    match reports.as_slice() {
        [first, rest @ ..] if rest.len() >= 2 => {
            match rest.iter().find(|report| *report != first) {
                Some(other) => Err(format!("{first:?} became {other:?}")),
                None => Ok(()),
            }
        }
        _ => Err(format!("the guest reported its memory only {} times", reports.len())),
    }
}

const fn typing_case(
    name: &'static str,
    guest_test: &'static str,
    passed: &'static str,
    check: fn(&Evidence) -> Result<(), String>,
) -> TestCase {
    TestCase {
        expectation: Expectation::Completion { line: passed, check },
        ..check_case(name, guest_test, passed, DEFAULT_MEMORY)
    }
}

fn tap(key: &'static str) -> [Step; 2] {
    [Step::Key(key, true), Step::Key(key, false)]
}

/// Every key alone, then with modifiers, then several at once.
fn all_keys() -> Vec<Step> {
    let mut steps: Vec<Step> = KEYS
        .iter()
        .map(|(key, ..)| *key)
        .filter(|key| *key != LAST_KEY)
        .chain(MODIFIERS.iter().map(|(key, _)| *key))
        .flat_map(tap)
        .collect();
    // The first loop has turned caps lock on.
    for modifier in ["shift", "shift_r", "ctrl", "alt_r", "meta_l", "caps_lock"] {
        steps.push(Step::Key(modifier, true));
        steps.extend(["q", "1", "slash", "up", "kp_enter"].into_iter().flat_map(tap));
        steps.push(Step::Key(modifier, false));
    }
    steps.extend(["num_lock", "kp_1"].into_iter().flat_map(tap));
    steps.push(Step::Key("shift", true));
    steps.extend(["kp_decimal", "num_lock", "kp_0"].into_iter().flat_map(tap));
    steps.push(Step::Key("shift", false));
    let chord = ["ctrl_r", "shift", "a", "o", "m", "left"];
    steps.extend(chord.map(|key| Step::Key(key, true)));
    steps.extend(chord.map(|key| Step::Key(key, false)));
    steps.extend(tap(LAST_KEY));
    steps
}

fn fast_typing() -> Vec<Step> {
    const REPEATS: usize = 25;
    let word = ["h", "e", "l", "l", "o", "spc", "home", "right"].into_iter().flat_map(tap);
    let shifted = [Step::Key("shift", true)]
        .into_iter()
        .chain(["m", "a", "end"].into_iter().flat_map(tap))
        .chain([Step::Key("shift", false)]);
    let mut steps: Vec<Step> = word.chain(shifted).collect::<Vec<_>>().repeat(REPEATS);
    steps.extend(tap(LAST_KEY));
    steps
}

/// Removes the keyboard at rest, with keys held and while the guest sets it up.
fn replugging() -> Vec<Step> {
    const ROUNDS: u64 = 25;
    const REPORT_KEY: &str = "f11";
    let mut steps = tap("a").to_vec();
    for round in 0..ROUNDS {
        steps.extend([Step::Unplug, Step::Plug]);
        steps.extend(tap("h"));
        steps.extend([Step::Key("e", true), Step::Key("1", true), Step::Unplug]);
        // The guest waits 100 ms until it touches a new device.
        steps.push(Step::PlugBriefly(if round % 4 == 0 { round } else { 90 + round * 3 }));
        steps.push(Step::Plug);
        steps.extend(["l", "up", "caps_lock"].into_iter().flat_map(tap));
        if round % 5 == 4 {
            steps.extend(tap(REPORT_KEY));
        }
    }
    steps.extend(tap(LAST_KEY));
    steps
}

fn flapping() -> Vec<Step> {
    let mut steps = tap("a").to_vec();
    steps.extend([Step::Unplug, Step::Flap]);
    steps.extend(tap("h"));
    steps.extend(tap(LAST_KEY));
    steps
}

#[derive(Clone, Copy)]
struct Locks {
    caps: bool,
    num: bool,
}

/// What the kernel must log for the steps.
fn expected_lines(steps: &[Step]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut held: Vec<&str> = Vec::new();
    let mut locks = Locks { caps: false, num: true };
    for step in steps {
        match *step {
            Step::Key(key, true) => {
                held.push(key);
                locks.caps ^= key == "caps_lock";
                locks.num ^= key == "num_lock";
                lines.push(expected_line(key, true, &held, locks));
            }
            Step::Key(key, false) => {
                held.retain(|other| *other != key);
                lines.push(expected_line(key, false, &held, locks));
            }
            Step::Unplug => {
                while !held.is_empty() {
                    let key = held.remove(0);
                    lines.push(expected_line(key, false, &held, locks));
                }
            }
            Step::Plug | Step::PlugBriefly(_) | Step::Flap => {}
        }
    }
    lines
}

fn expected_line(key: &str, is_pressed: bool, held: &[&str], locks: Locks) -> String {
    let modifiers: Vec<&str> =
        MODIFIERS.iter().filter(|(key, _)| held.contains(key)).map(|(_, name)| *name).collect();
    let modifier = MODIFIERS.iter().find(|(name, _)| *name == key).map(|(_, name)| (*name, None));
    let plain =
        || KEYS.iter().find(|(name, ..)| *name == key).map(|(_, name, types)| (*name, *types));
    let (name, types) = modifier.or_else(plain).expect("scripts use only keys from the tables");
    let direction = if is_pressed { "down" } else { "up" };
    let mut line = format!("{KEY_PREFIX}{name} {direction}");
    for modifier in &modifiers {
        line.push_str(" +");
        line.push_str(modifier);
    }
    if locks.caps {
        line.push_str(" +caps");
    }
    let has_shift = modifiers.iter().any(|name| name.ends_with("Shift"));
    let makes_command = modifiers.iter().any(|name| !name.ends_with("Shift"));
    if let Some((plain, shifted)) = types
        && !makes_command
        && (!KEYPAD_WITH_TWO_MEANINGS.contains(&key) || locks.num != has_shift)
    {
        let is_shifted = has_shift != (locks.caps && plain.is_ascii_lowercase());
        line.push_str(&format!(" {:?}", if is_shifted { shifted } else { plain }));
    }
    line
}

fn is_key_line(line: &str) -> bool {
    line.starts_with(KEY_PREFIX)
}

fn check_typed(evidence: &Evidence, steps: &[Step]) -> Result<(), String> {
    let expected = expected_lines(steps);
    let logged: Vec<&String> = evidence.serial.iter().filter(|line| is_key_line(line)).collect();
    let difference = (0..expected.len().max(logged.len()))
        .find(|&index| logged.get(index).copied() != expected.get(index));
    match difference {
        None => Ok(()),
        Some(index) => {
            Err(format!("event {index} is {:?}, not {:?}", logged.get(index), expected.get(index)))
        }
    }
}

/// Types the steps once the guest is ready.
struct Typist {
    arguments: Vec<String>,
    /// How the line starts that the guest logs for a keyboard that can be plugged.
    keyboard_line: Option<&'static str>,
    steps: Vec<Step>,
}

fn typist(
    arguments: &[&str],
    keyboard_line: Option<&'static str>,
    steps: Vec<Step>,
) -> Result<Box<dyn Rig>, String> {
    let arguments = arguments.iter().map(|&argument| argument.to_owned()).collect();
    Ok(Box::new(Typist { arguments, keyboard_line, steps }))
}

impl Typist {
    /// Sends the keys of one burst and waits until the guest has logged all events so far.
    fn send(
        &self,
        guest: &mut Guest,
        keys: &[(&str, bool)],
        event_count: usize,
    ) -> Result<(), String> {
        if !keys.is_empty() {
            guest.qmp()?.send_keys(keys)?;
        }
        wait_for_count(guest, event_count, is_key_line)
            .map_err(|error| format!("after {keys:?}, waiting for event {event_count}: {error}"))
    }

    fn wait_for_keyboards(&self, guest: &mut Guest, count: usize) -> Result<(), String> {
        let Some(start) = self.keyboard_line else { return Ok(()) };
        wait_for_count(guest, count, |line| line.starts_with(start))
            .map_err(|error| format!("waiting for keyboard {count}: {error}"))
    }

    fn count_keyboards(&self, guest: &mut Guest) -> Result<usize, String> {
        // The guest may still be about to log a line for what it did before the end.
        thread::sleep(Duration::from_millis(300));
        let count = Cell::new(0);
        let start = self.keyboard_line.unwrap_or_default();
        guest.wait(|lines| {
            count.set(count_lines(lines, |line| line.starts_with(start)));
            Progress::Done
        })?;
        Ok(count.get())
    }
}

fn count_lines(lines: &[String], is_counted: impl Fn(&str) -> bool) -> usize {
    lines.iter().filter(|line| is_counted(line)).count()
}

fn wait_for_count(
    guest: &mut Guest,
    count: usize,
    is_counted: impl Fn(&str) -> bool,
) -> Result<(), String> {
    guest.wait(|lines| match serial::first_failure(lines) {
        Some(failure) => Progress::Failed(failure.to_owned()),
        None if count_lines(lines, &is_counted) >= count => Progress::Done,
        None => Progress::Running,
    })
}

fn wait_for_keyboard_line(guest: &mut Guest) -> Result<(), String> {
    wait_for_count(guest, 1, |line| line.starts_with(USB_KEYBOARD_LINE))
}

impl Rig for Typist {
    fn arguments(&self) -> Result<Vec<String>, String> {
        Ok(self.arguments.clone())
    }

    fn exercise(&mut self, guest: &mut Guest) -> Result<(), String> {
        guest.wait_for_line(READY)?;
        let mut keyboard_count = 1;
        self.wait_for_keyboards(guest, keyboard_count)?;
        let mut burst = Vec::new();
        for (index, step) in self.steps.iter().enumerate() {
            let next = self.steps.get(index + 1);
            match *step {
                Step::Key(key, is_pressed) => {
                    burst.push((key, is_pressed));
                    if burst.len() < BURST && matches!(next, Some(Step::Key(..))) {
                        continue;
                    }
                }
                Step::Unplug => guest.qmp()?.unplug(KEYBOARD_ID)?,
                Step::Plug => {
                    guest.qmp()?.plug(PLUGGED_KEYBOARD)?;
                    keyboard_count += 1;
                    self.wait_for_keyboards(guest, keyboard_count)?;
                }
                Step::PlugBriefly(milliseconds) => {
                    guest.qmp()?.plug(PLUGGED_KEYBOARD)?;
                    thread::sleep(Duration::from_millis(milliseconds));
                    guest.qmp()?.unplug(KEYBOARD_ID)?;
                    // If it was there for long enough, the guest has said so.
                    keyboard_count = self.count_keyboards(guest)?;
                }
                Step::Flap => {
                    for _ in 0..FLAPS {
                        guest.qmp()?.plug(KEYBOARD_AT_FIRST_PORT)?;
                        thread::sleep(FLAP_TIME);
                        guest.qmp()?.unplug(KEYBOARD_ID)?;
                        thread::sleep(FLAP_GAP);
                    }
                    keyboard_count = self.count_keyboards(guest)? + 1;
                    guest.qmp()?.plug(KEYBOARD_AT_FIRST_PORT)?;
                    self.wait_for_keyboards(guest, keyboard_count)?;
                }
            }
            let event_count = expected_lines(&self.steps[..=index]).len();
            self.send(guest, &burst, event_count)?;
            burst.clear();
        }
        Ok(())
    }
}

const KEYBOARD_ID: &str = "keyboard";
const PLUGGED_KEYBOARD: &[(&str, &str)] = &[("driver", "usb-kbd"), ("id", KEYBOARD_ID)];
const KEYBOARD_AT_FIRST_PORT: &[(&str, &str)] =
    &[("driver", "usb-kbd"), ("id", KEYBOARD_ID), ("port", "1")];
/// Enough for several pauses.
const FLAPS: usize = 40;
/// The guest has begun to set the keyboard up by then.
const FLAP_TIME: Duration = Duration::from_millis(130);
const FLAP_GAP: Duration = Duration::from_millis(70);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expected_lines_follow_modifiers_and_unplugging() {
        let steps = [
            Step::Key("caps_lock", true),
            Step::Key("caps_lock", false),
            Step::Key("q", true),
            Step::Key("shift", true),
            Step::Key("1", true),
            Step::Unplug,
        ];
        assert_eq!(
            expected_lines(&steps),
            [
                "[test] key CapsLock down +caps",
                "[test] key CapsLock up +caps",
                "[test] key Q down +caps 'Q'",
                "[test] key LeftShift down +LeftShift +caps",
                "[test] key Digit1 down +LeftShift +caps '!'",
                "[test] key Q up +LeftShift +caps 'q'",
                "[test] key LeftShift up +caps",
                "[test] key Digit1 up +caps '1'",
            ]
        );
    }

    #[test]
    fn a_missing_wrong_or_extra_event_fails() {
        let steps = [Step::Key("a", true), Step::Key("a", false)];
        let check = |lines: &[&str]| {
            let serial = lines.iter().map(|&line| line.to_owned()).collect();
            check_typed(&Evidence { serial, screen: Vec::new() }, &steps)
        };
        let [down, up] = ["[test] key A down 'a'", "[test] key A up 'a'"];
        assert_eq!(check(&["[info] kernel", down, up]), Ok(()));
        for lines in [&[down][..], &[up, down], &[down, up, down]] {
            assert!(check(lines).is_err(), "{lines:?}");
        }
    }
}
