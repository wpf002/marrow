//! What programs do with a terminal, and the references to it.

use super::output::WRITTEN_BYTES;
use super::state::{ReadKind, Reader, State};
use super::{References, Side, TerminalId};
use crate::memory::user_buffer::UserBuffer;
use crate::process::{self, InterruptScope, ProcessId};
use crate::sync::SpinLock;
use crate::task::{Interrupted, WaitQueue, notify_pollers};
use abi::{Error, Readiness};
use terminal::Key;

static TERMINALS: [Terminal; TerminalId::COUNT] = [const { Terminal::new() }; TerminalId::COUNT];

pub(super) struct Terminal {
    pub(super) state: SpinLock<State>,
    /// Stay empty for the terminal of the machine.
    pub(super) references: SpinLock<References>,
    /// Reads that wait for keys.
    pub(super) readers: WaitQueue,
    /// Writes that wait for room.
    pub(super) writers: WaitQueue,
    /// Whoever shows the output.
    pub(super) display: WaitQueue,
}

impl Terminal {
    const fn new() -> Self {
        Self {
            state: SpinLock::new(State::new()),
            references: SpinLock::new(References::NONE),
            readers: WaitQueue::new(),
            writers: WaitQueue::new(),
            display: WaitQueue::new(),
        }
    }

    /// After output has come.
    fn wake_display(&self) {
        self.display.wake_all();
        notify_pollers();
    }
}

pub(super) fn terminal(id: TerminalId) -> &'static Terminal {
    &TERMINALS[id.index()]
}

/// Whether somebody shows it.
pub fn is_open(id: TerminalId) -> bool {
    id == TerminalId::MACHINE || terminal(id).references.lock().count(Side::Window) > 0
}

/// Adds a reference, which a later [`release`] must drop.
pub fn retain(id: TerminalId, side: Side) {
    if id != TerminalId::MACHINE {
        terminal(id).references.lock().add(side);
    }
}

/// Drops a reference. The last one to the side of the window ends all processes whose terminal it is.
pub fn release(id: TerminalId, side: Side) {
    if id == TerminalId::MACHINE {
        return;
    }
    let terminal = terminal(id);
    let is_last = terminal.references.lock().remove(side);
    if !is_last {
        return;
    }
    if side == Side::Window {
        process::end_terminal(id);
        terminal.readers.wake_all();
        terminal.writers.wake_all();
    }
    terminal.wake_display();
}

/// As [`abi::Call::Read`], [`abi::Call::ReadLine`] or [`abi::Call::ReadSecret`] on a terminal.
pub fn read(id: TerminalId, buffer: &UserBuffer, kind: ReadKind) -> Result<usize, Error> {
    let terminal = terminal(id);
    let group = process::current_group();
    if !is_open(id) || buffer.is_empty() {
        return Ok(0);
    }
    if !process::is_in_foreground(id, group) {
        return Err(Error::NotPermitted);
    }
    let interruptions = terminal.state.lock().interruptions();
    let reader = Reader { group, kind, interruptions };
    let mut result = Ok(0);
    let waited = terminal.readers.wait_interruptibly(None, || {
        if !is_open(id) {
            return true;
        }
        let mut state = terminal.state.lock();
        let progress = if process::is_in_foreground(id, group) {
            state.read(reader, buffer.len(), |bytes| buffer.start(bytes.len()).write(bytes))
        } else {
            state.abandon(reader);
            Some(Err(Error::NotPermitted))
        };
        drop(state);
        // What the editor has written.
        terminal.wake_display();
        progress.is_some_and(|progress| {
            result = progress;
            true
        })
    });
    if let Err(Interrupted) = waited {
        terminal.state.lock().abandon(reader);
        return Err(Error::Interrupted);
    }
    result
}

/// As [`abi::Call::Write`] on a terminal.
pub fn write(id: TerminalId, buffer: &UserBuffer) -> Result<usize, Error> {
    let terminal = terminal(id);
    let mut storage = [0; WRITTEN_BYTES];
    let mut count = 0;
    while count < buffer.len() {
        let text = &mut storage[..WRITTEN_BYTES.min(buffer.len() - count)];
        buffer.part(count, text.len()).read(text)?;
        let mut has_window = true;
        terminal
            .writers
            .wait_interruptibly(None, || {
                has_window = is_open(id);
                !has_window || terminal.state.lock().output.push_text(text)
            })
            .map_err(|Interrupted| Error::Interrupted)?;
        if !has_window {
            return if count == 0 { Err(Error::BrokenPipe) } else { Ok(count) };
        }
        terminal.wake_display();
        count += text.len();
    }
    Ok(count)
}

/// What a program can do with its side. Edits the line as a read would, because only that tells whether
/// it is complete.
pub fn readiness(id: TerminalId) -> Readiness {
    if !is_open(id) {
        return Readiness::READABLE | Readiness::WRITABLE | Readiness::CLOSED;
    }
    let terminal = terminal(id);
    let group = process::current_group();
    let is_in_foreground = process::is_in_foreground(id, group);
    let mut state = terminal.state.lock();
    let mut ready = Readiness::NONE;
    let length_before = state.output.len();
    let reader = Reader { group, kind: ReadKind::Line, interruptions: state.interruptions() };
    if is_in_foreground && state.finish_line(reader).is_some() {
        ready = ready | Readiness::READABLE;
    }
    if state.output.has_room_for_text() {
        ready = ready | Readiness::WRITABLE;
    }
    let has_echo = state.output.len() != length_before;
    drop(state);
    if has_echo {
        terminal.wake_display();
    }
    ready
}

/// To be called once `group` has got the foreground. Who had it learns that without another key.
pub fn pass_to(id: TerminalId, group: ProcessId) {
    let terminal = terminal(id);
    terminal.state.lock().pass_to(group);
    terminal.readers.wake_all();
}

/// Takes a key from any device. Ctrl+C and Ctrl+\ work at once, even if nobody reads.
pub fn press(id: TerminalId, key: Key) {
    let terminal = terminal(id);
    let mut state = terminal.state.lock();
    let scope = match key {
        Key::Interrupt => Some(InterruptScope::Group),
        Key::InterruptAll => Some(InterruptScope::Session),
        _ => None,
    };
    match scope {
        Some(scope) => state.interrupt(key, process::interrupt_foreground(id, scope)),
        None => state.press(key),
    }
    drop(state);
    terminal.readers.wake_all();
    terminal.wake_display();
}

/// Takes what is to be shown next, and returns its length.
pub(crate) fn take_output(id: TerminalId, part: &mut [u8]) -> usize {
    let terminal = terminal(id);
    let count = terminal.state.lock().output.take(part);
    if count > 0 {
        terminal.writers.wake_all();
        // The editor needs room as well.
        terminal.readers.wake_all();
        notify_pollers();
    }
    count
}
