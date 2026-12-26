//! The standard input, output and error of a program that came with an argument block.

use crate::files::File;
use abi::Error;
use core::fmt::{self, Write};
use core::mem::ManuallyDrop;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Stream {
    Input = 0,
    Output = 1,
    Error = 2,
}

/// One bit for each [`Stream`] that the program got. Without it, a file that is opened later could be
/// taken for one, because it gets the lowest free descriptor.
static PRESENT: AtomicU32 = AtomicU32::new(0);

/// Must run before the program opens anything.
pub(crate) fn find_streams() {
    let mut present = 0;
    for stream in [Stream::Input, Stream::Output, Stream::Error] {
        if borrow(stream).status().is_ok() {
            present |= 1 << stream as u32;
        }
    }
    PRESENT.store(present, Relaxed);
}

/// Dropping the result closes nothing.
pub fn standard(stream: Stream) -> Option<ManuallyDrop<File>> {
    (PRESENT.load(Relaxed) & 1 << stream as u32 != 0).then(|| borrow(stream))
}

fn borrow(stream: Stream) -> ManuallyDrop<File> {
    ManuallyDrop::new(File::from_descriptor(stream as u32))
}

/// Bytes of a message that reach the standard error in one call, so that messages of several programs
/// don't mix.
const MESSAGE_BYTES: usize = 512;

/// Collects a message without the heap, which can be full.
struct Message {
    target: ManuallyDrop<File>,
    bytes: [u8; MESSAGE_BYTES],
    length: usize,
    result: Result<(), Error>,
}

impl Message {
    fn flush(&mut self) {
        if self.result.is_ok() {
            self.result = self.target.write_all(&self.bytes[..self.length]);
        }
        self.length = 0;
    }
}

impl Write for Message {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for &byte in text.as_bytes() {
            if self.length == MESSAGE_BYTES {
                self.flush();
            }
            self.bytes[self.length] = byte;
            self.length += 1;
        }
        Ok(())
    }
}

/// Writes to the standard error at once.
pub fn write_error(message: fmt::Arguments) -> Result<(), Error> {
    let target = standard(Stream::Error).ok_or(Error::BadDescriptor)?;
    let mut writer = Message { target, bytes: [0; MESSAGE_BYTES], length: 0, result: Ok(()) };
    if writer.write_fmt(message).is_err() {
        return Err(Error::InvalidArgument);
    }
    writer.flush();
    writer.result
}

/// Used by [`error_line!`](crate::error_line).
pub fn show_error_line(line: fmt::Arguments) {
    // If this fails, there is no better place to tell anybody.
    let _ = write_error(format_args!("{line}\n"));
}

/// Shows a line on the standard error, if there is one.
#[macro_export]
macro_rules! error_line {
    ($($argument:tt)*) => { $crate::streams::show_error_line(format_args!($($argument)*)) };
}
