//! Presses keys while programs use the terminal. No thread shows its output here, so this looks at
//! what would be shown.

use super::{SUCCESS, start_at_terminal, with_program};
use crate::guest_tests::user::ends_with;
use crate::process;
use crate::terminal::{TerminalId, press, take_output};
use crate::{error, task};
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;
use terminal::{Decoder, Key};
use usertests::processes::{LAST_LINE, SHOWN, TYPED, long_output, scenario};

/// Between two presses of a key that only works once the program is ready.
const PRESS_INTERVAL: Duration = Duration::from_millis(30);

pub fn terminal() -> bool {
    with_program(|| {
        lines_are_edited()
            && reads_are_interrupted()
            && children_are_interrupted()
            && background()
            && long_output_is_shown()
    })
}

fn type_text(text: &[u8]) {
    let mut decoder = Decoder::new();
    text.iter()
        .filter_map(|&byte| decoder.decode(byte))
        .for_each(|key| press(TerminalId::MACHINE, key));
}

/// Everything that waits to be shown.
fn shown() -> Vec<u8> {
    let mut text = Vec::new();
    let mut part = [0; 100];
    loop {
        match take_output(TerminalId::MACHINE, &mut part) {
            0 => return text,
            count => text.extend_from_slice(&part[..count]),
        }
    }
}

/// The keys come before anyone reads.
fn lines_are_edited() -> bool {
    type_text(TYPED);
    let Some(program) = start_at_terminal(scenario::TERMINAL_LINES, false) else { return false };
    if !ends_with(program, SUCCESS) {
        return false;
    }
    let text = shown();
    if text != SHOWN {
        error!("process-terminal: this was shown: {:?}", String::from_utf8_lossy(&text));
    }
    text == SHOWN
}

/// Presses the key until `is_done`.
fn press_until(key: Key, is_done: impl Fn() -> bool) {
    while !is_done() {
        press(TerminalId::MACHINE, key);
        task::sleep(PRESS_INTERVAL);
        shown();
    }
}

fn reads_are_interrupted() -> bool {
    let Some(program) = start_at_terminal(scenario::TERMINAL_INTERRUPTED, false) else {
        return false;
    };
    press_until(Key::Interrupt, || !process::is_running(program));
    ends_with(program, SUCCESS)
}

/// Between two children the program is alone, and drops what is typed too early.
fn children_are_interrupted() -> bool {
    let Some(program) = start_at_terminal(scenario::TERMINAL_CHILDREN, false) else {
        return false;
    };
    while process::is_running(program) {
        if process::count() > 1 {
            press(TerminalId::MACHINE, Key::Interrupt);
        } else {
            type_text(LAST_LINE.as_bytes());
            press(TerminalId::MACHINE, Key::Enter);
        }
        task::sleep(PRESS_INTERVAL);
        shown();
    }
    // Drops the lines that the program didn't read.
    press(TerminalId::MACHINE, Key::Interrupt);
    shown();
    ends_with(program, SUCCESS)
}

/// A program that waits for a line only finds out with the next key that others have the foreground.
fn background() -> bool {
    let Some(program) = start_at_terminal(scenario::TERMINAL_BACKGROUND, false) else {
        return false;
    };
    press_until(Key::Left, || !process::is_running(program));
    press(TerminalId::MACHINE, Key::Interrupt);
    shown();
    ends_with(program, SUCCESS)
}

/// A writer that found the terminal's buffer full goes on when there is room.
fn long_output_is_shown() -> bool {
    let Some(program) = start_at_terminal(scenario::TERMINAL_WRITER, false) else { return false };
    let mut text = Vec::new();
    while process::is_running(program) {
        task::sleep(PRESS_INTERVAL);
        text.extend(shown());
    }
    text.extend(shown());
    let is_complete = text.iter().copied().eq(long_output());
    if !is_complete {
        error!("process-terminal: {} bytes of the long output were shown", text.len());
    }
    is_complete && ends_with(program, SUCCESS)
}

/// Ends programs in every state, among them some that wait for the terminal.
pub fn states_can_be_ended() -> bool {
    let has_succeeded = start_at_terminal(scenario::TERMINATE, false)
        .is_some_and(|program| ends_with(program, SUCCESS));
    shown();
    has_succeeded
}
