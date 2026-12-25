//! Logs what is typed. The host types and compares.

use super::drivers::is_low_memory_used_up;
use super::load::Load;
use crate::drivers::input::{self, KeyCode, KeyEvent, Modifiers};
use crate::error;
use crate::log::{self, Level};
use crate::memory::{self, global_heap};
use core::fmt;
use core::time::Duration;

/// These lines, the format of the events and the meaning of the last two keys are mirrored in
/// `tools/xtask/src/cases/input.rs`.
const READY: &str = "keys: ready";
/// Makes the test log how much memory is free.
const REPORT_KEY: KeyCode = KeyCode::F11;
/// Its release ends the test.
const LAST_KEY: KeyCode = KeyCode::F12;

/// Longer than the host lets pass between two keys, also while it plugs keyboards.
const TIME_LIMIT: Duration = Duration::from_secs(60);

pub fn keys() -> bool {
    log::write_to_serial(Level::Test, format_args!("{READY}"));
    loop {
        let Some(event) = input::read_key(TIME_LIMIT) else {
            error!("keys: nothing was typed for {TIME_LIMIT:?}");
            return false;
        };
        log::write_to_serial(Level::Test, format_args!("{}", Line(event)));
        match (event.key, event.is_pressed) {
            (REPORT_KEY, true) => report_memory(),
            (LAST_KEY, false) => break,
            _ => {}
        }
    }
    let dropped = input::dropped_key_events();
    if dropped != 0 {
        error!("keys: {dropped} events were dropped");
    }
    dropped == 0
}

pub fn keys_high() -> bool {
    is_low_memory_used_up() && keys()
}

pub fn keys_under_load() -> bool {
    let Some(load) = Load::start() else { return false };
    let all_arrived = keys();
    load.stop() && all_arrived
}

fn report_memory() {
    let frames = memory::free_frame_count();
    let heap = global_heap::used_size();
    log::write_to_serial(
        Level::Test,
        format_args!("keys: {frames} frames free, {heap} bytes of heap used"),
    );
}

struct Line(KeyEvent);

impl fmt::Display for Line {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(KeyEvent { key, is_pressed, modifiers, character }) = self;
        let direction = if *is_pressed { "down" } else { "up" };
        write!(formatter, "key {key:?} {direction}")?;
        let Modifiers { left_shift, right_shift, left_control, right_control, .. } = *modifiers;
        let Modifiers { left_alt, right_alt, left_super, right_super, caps_lock, .. } = *modifiers;
        for (is_on, name) in [
            (left_control, "LeftControl"),
            (left_shift, "LeftShift"),
            (left_alt, "LeftAlt"),
            (left_super, "LeftSuper"),
            (right_control, "RightControl"),
            (right_shift, "RightShift"),
            (right_alt, "RightAlt"),
            (right_super, "RightSuper"),
            (caps_lock, "caps"),
        ] {
            if is_on {
                write!(formatter, " +{name}")?;
            }
        }
        match character {
            Some(character) => write!(formatter, " {character:?}"),
            None => Ok(()),
        }
    }
}
