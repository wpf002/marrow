//! The buffered standard output.

use crate::files::File;
use crate::streams::{Stream, standard};
use abi::{Error, FileKind};
use alloc::vec::Vec;
use core::fmt::{self, Write};
use core::mem::ManuallyDrop;

const BUFFER_BYTES: usize = 16 * 1024;

/// The output has failed, so there is no point in going on. [`Output`] keeps the reason.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputFailed;

pub struct Output {
    /// `None` if the program has no standard output.
    target: Option<ManuallyDrop<File>>,
    buffer: Vec<u8>,
    is_terminal: bool,
    /// The first error. Nothing is written after it.
    error: Option<Error>,
}

impl Output {
    pub(crate) fn standard() -> Self {
        let target = standard(Stream::Output);
        let status = target.as_ref().and_then(|target| target.status().ok());
        let is_terminal = status.is_some_and(|status| status.kind == FileKind::Terminal);
        Self { target, buffer: Vec::new(), is_terminal, error: None }
    }

    pub fn write(&mut self, data: &[u8]) -> Result<(), OutputFailed> {
        self.push(data);
        self.end_write(data.contains(&b'\n'))
    }

    /// Used by [`print!`](crate::print).
    pub fn write_text(&mut self, text: fmt::Arguments) -> Result<(), OutputFailed> {
        let length = self.buffer.len();
        if self.write_fmt(text).is_err() {
            self.error.get_or_insert(Error::InvalidArgument);
        }
        // If the buffer was emptied in between, a line may have ended as well.
        let added = self.buffer.get(length..).unwrap_or(&self.buffer);
        let ends_line = added.contains(&b'\n');
        self.end_write(ends_line)
    }

    /// Hands everything to the kernel.
    pub fn flush(&mut self) -> Result<(), OutputFailed> {
        if self.error.is_none() && !self.buffer.is_empty() {
            let result = match &self.target {
                Some(target) => target.write_all(&self.buffer),
                None => Err(Error::BadDescriptor),
            };
            self.error = result.err();
        }
        self.buffer.clear();
        self.check()
    }

    /// Flushes and returns the first error of all.
    pub(crate) fn finish(mut self) -> Result<(), Error> {
        self.flush().map_err(|OutputFailed| self.error.unwrap_or(Error::BadDescriptor))
    }

    fn push(&mut self, data: &[u8]) {
        for piece in data.chunks(BUFFER_BYTES) {
            if self.buffer.len() + piece.len() > BUFFER_BYTES && self.flush().is_err() {
                return;
            }
            self.buffer.extend_from_slice(piece);
        }
    }

    fn end_write(&mut self, ends_line: bool) -> Result<(), OutputFailed> {
        if self.is_terminal && ends_line { self.flush() } else { self.check() }
    }

    fn check(&self) -> Result<(), OutputFailed> {
        if self.error.is_none() { Ok(()) } else { Err(OutputFailed) }
    }
}

impl Write for Output {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.push(text.as_bytes());
        Ok(())
    }
}

/// Writes formatted text to an [`Output`].
#[macro_export]
macro_rules! print {
    ($output:expr, $($argument:tt)*) => {
        $output.write_text(format_args!($($argument)*))
    };
}
