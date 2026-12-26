//! Terminals: those that belong to a window, and lines that nobody may see.

use crate::files::File;
use crate::system::{call, make_pair};
use abi::{Call, Error};

/// The side of a terminal that a window has. Dropping it ends all programs whose terminal it is.
#[derive(Debug)]
pub struct TerminalWindow(File);

impl TerminalWindow {
    /// Makes a terminal. Returns the side for the window and the one for programs.
    pub fn new(columns: u64, rows: u64) -> Result<(Self, File), Error> {
        // SAFETY: the kernel writes only a pair to the address, which is there for this alone.
        let sides =
            make_pair(|address| unsafe { call(Call::CreateTerminal, [columns, rows, address]) })?;
        Ok((Self(File::from_descriptor(sides.first)), File::from_descriptor(sides.second)))
    }

    pub fn descriptor(&self) -> u32 {
        self.0.descriptor() as u32
    }

    /// Sends keys as a terminal at a serial line does. Never waits.
    pub fn send_keys(&self, bytes: &[u8]) -> Result<(), Error> {
        self.0.write_all(bytes)
    }

    /// Reads what is to be shown. Waits until there is something, and returns 0 when no program has
    /// the other side any more.
    pub fn read(&self, buffer: &mut [u8]) -> Result<usize, Error> {
        self.0.read(buffer)
    }

    pub fn resize(&self, columns: u64, rows: u64) -> Result<(), Error> {
        // SAFETY: the call touches no memory.
        unsafe { call(Call::ResizeTerminal, [self.descriptor().into(), columns, rows]) }.map(drop)
    }
}

/// Reads a line from a terminal, which shows nothing of it but its end. Returns 0 at the end of the
/// input. The caller should overwrite the line when it isn't needed any more.
pub fn read_secret(terminal: &File, line: &mut [u8]) -> Result<usize, Error> {
    let arguments = [terminal.descriptor(), line.as_mut_ptr() as u64, line.len() as u64];
    // SAFETY: the kernel writes only to `line`, which is borrowed for this alone.
    unsafe { call(Call::ReadSecret, arguments) }.map(|count| count as usize)
}
