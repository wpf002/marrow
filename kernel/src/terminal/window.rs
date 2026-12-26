//! What the program with the window of a terminal does with its side.

use super::device::{press, take_output, terminal};
use super::{Side, TerminalId};
use crate::memory::user_buffer::UserBuffer;
use crate::task::Interrupted;
use abi::{Error, Readiness};

/// Bytes copied at a time.
const PART_BYTES: usize = 256;

/// Makes a terminal with one reference to the window's side and one to that of the programs.
pub fn create(columns: usize) -> Result<TerminalId, Error> {
    for id in TerminalId::all().filter(|id| *id != TerminalId::MACHINE) {
        let mut references = terminal(id).references.lock();
        if references.is_free() {
            references.add(Side::Window);
            references.add(Side::Program);
            drop(references);
            terminal(id).state.lock().reset(columns);
            return Ok(id);
        }
    }
    Err(Error::LimitReached)
}

pub fn resize(id: TerminalId, columns: usize) {
    terminal(id).state.lock().resize(columns);
    terminal(id).display.wake_all();
}

/// Gives what is to be shown. Waits if there is nothing, and gives 0 once no program can write.
pub fn read_output(id: TerminalId, buffer: &UserBuffer) -> Result<usize, Error> {
    let terminal = terminal(id);
    let mut part = [0; PART_BYTES];
    let mut count = 0;
    while count < buffer.len() {
        let room = PART_BYTES.min(buffer.len() - count);
        let mut taken = take_output(id, &mut part[..room]);
        if taken == 0 && count == 0 {
            terminal
                .display
                .wait_interruptibly(None, || {
                    taken = take_output(id, &mut part[..room]);
                    taken > 0 || !has_programs(id)
                })
                .map_err(|Interrupted| Error::Interrupted)?;
        }
        if taken == 0 {
            break;
        }
        buffer.part(count, taken).write(&part[..taken])?;
        count += taken;
    }
    Ok(count)
}

/// Takes bytes as a serial terminal sends them. Never waits, and drops keys that don't fit.
pub fn write_keys(id: TerminalId, buffer: &UserBuffer) -> Result<usize, Error> {
    let mut part = [0; PART_BYTES];
    let mut count = 0;
    while count < buffer.len() {
        let bytes = &mut part[..PART_BYTES.min(buffer.len() - count)];
        buffer.part(count, bytes.len()).read(bytes)?;
        for &byte in &*bytes {
            let key = terminal(id).state.lock().decode(byte);
            key.into_iter().for_each(|key| press(id, key));
        }
        count += bytes.len();
    }
    // Keys can be those of a password.
    core::hint::black_box(&mut part).fill(0);
    Ok(count)
}

pub fn window_readiness(id: TerminalId) -> Readiness {
    let has_output = !terminal(id).state.lock().output.is_empty();
    let mut ready = Readiness::WRITABLE;
    if !has_programs(id) {
        ready = ready | Readiness::READABLE | Readiness::CLOSED;
    }
    if has_output {
        ready = ready | Readiness::READABLE;
    }
    ready
}

fn has_programs(id: TerminalId) -> bool {
    terminal(id).references.lock().count(Side::Program) > 0
}
