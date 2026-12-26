//! The threads that connect the terminal of the machine with its devices. The keyboards belong to the
//! program that has the display instead, as long as there is one.

use super::device::{press, take_output, terminal};
use super::keyboard::key_for;
use super::{TerminalId, serial_input};
use crate::drivers::input::events::key_event;
use crate::drivers::input::{self, KeyEvent};
use crate::{log, task, warning};
use core::time::Duration;

/// Bytes shown at a time. Other threads can run in between, because the screen is slow.
const SHOWN_BYTES: usize = 48;
/// How long a key must be held before it repeats, and how fast it does.
const REPEAT_DELAY: Duration = Duration::from_millis(500);
const REPEAT_INTERVAL: Duration = Duration::from_millis(40);
const LONGEST_WAIT: Duration = Duration::from_secs(3600);

/// Must be called once.
pub fn start() {
    for (name, entry) in [("terminal", show_output as fn()), ("keys", read_keyboards)] {
        if let Err(error) = task::spawn(name, entry) {
            warning!("the terminal doesn't work: {error}");
        }
    }
    serial_input::start();
}

fn show_output() {
    let mut part = [0; SHOWN_BYTES];
    loop {
        let mut count = 0;
        terminal(TerminalId::MACHINE).display.wait_until(|| {
            count = take_output(TerminalId::MACHINE, &mut part);
            count > 0
        });
        log::write_terminal(&part[..count]);
        task::yield_now();
    }
}

fn read_keyboards() {
    let mut repeated: Option<(KeyEvent, Option<u64>)> = None;
    let mut timeout = LONGEST_WAIT;
    loop {
        let event = input::read_key(timeout);
        let is_repeated = event.is_none();
        let owner = input::owner_of_events();
        // A key that was pressed for somebody else doesn't repeat for the new owner.
        let held = repeated.filter(|(_, presser)| *presser == owner).map(|(event, _)| event);
        let next = event.or(held);
        let repeats = next.is_some_and(|event| give(&event, is_repeated, owner.is_some()));
        repeated = next.filter(|_| repeats).map(|event| (event, owner));
        timeout = match (repeats, is_repeated) {
            (false, _) => LONGEST_WAIT,
            (true, false) => REPEAT_DELAY,
            (true, true) => REPEAT_INTERVAL,
        };
    }
}

/// Hands a key to the program with the display or to the terminal. Returns whether it repeats while it
/// is held.
fn give(event: &KeyEvent, is_repeated: bool, is_for_display: bool) -> bool {
    if is_for_display {
        input::push_event(key_event(event, is_repeated));
        return event.is_pressed && !event.key.is_modifier();
    }
    let key = key_for(event);
    key.into_iter().for_each(|key| press(TerminalId::MACHINE, key));
    key.is_some() && !event.modifiers.makes_commands()
}
