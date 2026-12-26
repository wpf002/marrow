//! The one terminal of the machine, and the threads that connect it to the devices.

use super::keyboard::key_for;
use super::serial_input;
use super::state::{Reader, State};
use crate::drivers::input::{self, KeyEvent};
use crate::memory::user_buffer::UserBuffer;
use crate::process::{self, InterruptScope};
use crate::sync::SpinLock;
use crate::task::{self, Interrupted, WaitQueue};
use crate::{log, warning};
use abi::Error;
use core::time::Duration;
use terminal::Key;

/// Bytes shown at a time. On a real serial port this takes about half a time slice.
const SHOWN_BYTES: usize = 48;
/// Bytes that a program hands over at a time.
const WRITTEN_BYTES: usize = 256;

/// How long a key is held before it counts as pressed again and again.
const REPEAT_DELAY: Duration = Duration::from_millis(500);
const REPEAT_INTERVAL: Duration = Duration::from_millis(40);
const LONGEST_WAIT: Duration = Duration::from_secs(3600);

static TERMINAL: Terminal = Terminal::new();

struct Terminal {
    state: SpinLock<State>,
    /// Reads that wait for keys.
    readers: WaitQueue,
    /// Writes that wait for room.
    writers: WaitQueue,
    /// The thread that shows the output.
    display: WaitQueue,
}

impl Terminal {
    const fn new() -> Self {
        Self {
            state: SpinLock::new(State::new()),
            readers: WaitQueue::new(),
            writers: WaitQueue::new(),
            display: WaitQueue::new(),
        }
    }
}

/// As [`abi::Call::Read`] on a terminal, or as [`abi::Call::ReadLine`] with the history.
pub fn read(buffer: &UserBuffer, uses_history: bool) -> Result<usize, Error> {
    let group = process::current_group();
    if !process::is_in_foreground(group) {
        return Err(Error::NotPermitted);
    }
    if buffer.is_empty() {
        return Ok(0);
    }
    let interruptions = TERMINAL.state.lock().interruptions();
    let reader = Reader { group, uses_history, interruptions };
    let mut result = Ok(0);
    let waited = TERMINAL.readers.wait_interruptibly(None, || {
        let mut state = TERMINAL.state.lock();
        let progress = if process::is_in_foreground(group) {
            state.read(reader, buffer.len(), |bytes| buffer.start(bytes.len()).write(bytes))
        } else {
            Some(Err(Error::NotPermitted))
        };
        drop(state);
        // What the editor has written.
        TERMINAL.display.wake_all();
        progress.is_some_and(|progress| {
            result = progress;
            true
        })
    });
    if let Err(Interrupted) = waited {
        TERMINAL.state.lock().abandon(reader);
        return Err(Error::Interrupted);
    }
    result
}

/// As [`abi::Call::Write`] on a terminal.
pub fn write(buffer: &UserBuffer) -> Result<usize, Error> {
    let mut storage = [0; WRITTEN_BYTES];
    let mut count = 0;
    while count < buffer.len() {
        let text = &mut storage[..WRITTEN_BYTES.min(buffer.len() - count)];
        buffer.part(count, text.len()).read(text)?;
        TERMINAL
            .writers
            .wait_interruptibly(None, || TERMINAL.state.lock().output.push_text(text))
            .map_err(|Interrupted| Error::Interrupted)?;
        TERMINAL.display.wake_all();
        count += text.len();
    }
    Ok(count)
}

/// Takes a key from any device. Ctrl+C and Ctrl+\ work at once, even if nobody reads.
pub fn press(key: Key) {
    let mut state = TERMINAL.state.lock();
    match key {
        Key::Interrupt => {
            let has_ended_any = process::interrupt_foreground(InterruptScope::Group);
            state.interrupt(key, has_ended_any);
        }
        Key::InterruptAll => {
            let has_ended_any = process::interrupt_foreground(InterruptScope::Session);
            state.interrupt(key, has_ended_any);
        }
        _ => state.press(key),
    }
    drop(state);
    TERMINAL.readers.wake_all();
    TERMINAL.display.wake_all();
}

/// Connects the terminal to the keyboards and the serial port. Must be called once. Until then
/// programs can write, and nothing of it is shown.
pub fn start() {
    for (name, entry) in [("terminal", show_output as fn()), ("terminal keys", read_keyboards)] {
        if let Err(error) = task::spawn(name, entry) {
            warning!("the terminal doesn't work: {error}");
        }
    }
    serial_input::start();
}

/// Takes what is to be shown next, and returns its length.
pub(crate) fn take_output(part: &mut [u8]) -> usize {
    let count = TERMINAL.state.lock().output.take(part);
    if count > 0 {
        TERMINAL.writers.wake_all();
        // The editor needs room as well.
        TERMINAL.readers.wake_all();
    }
    count
}

fn show_output() {
    let mut part = [0; SHOWN_BYTES];
    loop {
        let mut count = 0;
        TERMINAL.display.wait_until(|| {
            count = take_output(&mut part);
            count > 0
        });
        log::write_terminal(&part[..count]);
        task::yield_now();
    }
}

fn read_keyboards() {
    let mut repeated = None;
    let mut timeout = LONGEST_WAIT;
    loop {
        match input::read_key(timeout) {
            Some(event) => {
                repeated = pressed_key(&event);
                timeout = if repeated.is_some() { REPEAT_DELAY } else { LONGEST_WAIT };
            }
            None => {
                timeout = if repeated.is_some() { REPEAT_INTERVAL } else { LONGEST_WAIT };
                repeated.into_iter().for_each(press);
            }
        }
    }
}

/// Handles a key event. Returns the key if holding it repeats it.
fn pressed_key(event: &KeyEvent) -> Option<Key> {
    let key = key_for(event)?;
    press(key);
    let is_command = event.modifiers.makes_commands();
    (!is_command).then_some(key)
}
