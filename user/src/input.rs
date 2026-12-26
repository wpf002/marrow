//! Buffered input.

use crate::files::{File, Status};
use crate::streams::{Stream, standard};
use abi::Error;
use alloc::vec::Vec;
use core::mem::ManuallyDrop;

const BUFFER_BYTES: usize = 32 * 1024;

enum Source {
    Standard(ManuallyDrop<File>),
    File(File),
}

impl Source {
    fn file(&self) -> &File {
        match self {
            Self::Standard(file) => file,
            Self::File(file) => file,
        }
    }
}

pub struct Input {
    source: Source,
    buffer: Vec<u8>,
    /// How much of the buffer has been used.
    position: usize,
}

impl Input {
    pub fn standard() -> Result<Self, Error> {
        standard(Stream::Input)
            .map(|input| Self::new(Source::Standard(input)))
            .ok_or(Error::BadDescriptor)
    }

    pub fn from_file(file: File) -> Self {
        Self::new(Source::File(file))
    }

    fn new(source: Source) -> Self {
        Self { source, buffer: Vec::new(), position: 0 }
    }

    pub fn status(&self) -> Result<Status, Error> {
        self.source.file().status()
    }

    /// Returns what has been read but not used, after reading more if that is nothing. It is empty
    /// only at the end of the input.
    pub fn fill(&mut self) -> Result<&[u8], Error> {
        if self.position == self.buffer.len() {
            self.position = 0;
            self.buffer.clear();
            self.buffer.try_reserve_exact(BUFFER_BYTES).map_err(|_| Error::OutOfMemory)?;
            self.buffer.resize(BUFFER_BYTES, 0);
            let count = self.source.file().read(&mut self.buffer);
            self.buffer.truncate(count.unwrap_or(0));
            count?;
        }
        Ok(&self.buffer[self.position..])
    }

    /// Marks bytes of [`Self::fill`] as used.
    pub fn consume(&mut self, count: usize) {
        self.position = (self.position + count).min(self.buffer.len());
    }

    /// Adds the next line to `line`, with its line feed unless the input ends without one. Returns
    /// false if there is none.
    pub fn read_line(&mut self, line: &mut Vec<u8>) -> Result<bool, Error> {
        let mut has_any = false;
        loop {
            let available = self.fill()?;
            if available.is_empty() {
                return Ok(has_any);
            }
            has_any = true;
            let end = available.iter().position(|&byte| byte == b'\n').map(|index| index + 1);
            let piece = &available[..end.unwrap_or(available.len())];
            line.try_reserve(piece.len()).map_err(|_| Error::OutOfMemory)?;
            line.extend_from_slice(piece);
            let count = piece.len();
            self.consume(count);
            if end.is_some() {
                return Ok(true);
            }
        }
    }

    /// The size of the file, or 0 if the source has none.
    pub fn size(&self) -> u64 {
        self.source.file().status().map_or(0, |status| status.size)
    }
}
