//! The screen, and what keyboards and mice do.

use crate::files::File;
use crate::shared_memory::SharedMemory;
use crate::system::call;
use abi::limits::INPUT_EVENTS;
use abi::{Call, Error, RawDisplay, RawInputEvent, RawRectangle};

/// The screen and all input, until it is dropped. Only one program can have it.
#[derive(Debug)]
pub struct Display {
    file: File,
    size: RawDisplay,
}

impl Display {
    pub fn open() -> Result<Self, Error> {
        let mut bytes = [0; size_of::<RawDisplay>()];
        // SAFETY: the kernel writes only to `bytes`, which is there for this alone.
        let descriptor = unsafe { call(Call::OpenDisplay, [bytes.as_mut_ptr() as u64]) }?;
        let file = File::from_descriptor(descriptor as u32);
        Ok(Self { file, size: RawDisplay::from_bytes(bytes) })
    }

    pub fn descriptor(&self) -> u32 {
        self.file.descriptor() as u32
    }

    pub fn size(&self) -> RawDisplay {
        self.size
    }

    /// Shows parts of an image that has all pixels of the screen, row by row.
    pub fn present(&self, image: &SharedMemory, parts: &[RawRectangle]) -> Result<(), Error> {
        let arguments = [
            self.descriptor().into(),
            image.descriptor().into(),
            parts.as_ptr() as u64,
            parts.len() as u64,
        ];
        // SAFETY: the kernel only reads the parts.
        unsafe { call(Call::Present, arguments) }.map(drop)
    }

    /// Gives what has happened since the last time. Never waits.
    pub fn read_input<'a>(
        &self,
        events: &'a mut [RawInputEvent; INPUT_EVENTS],
    ) -> Result<&'a [RawInputEvent], Error> {
        let arguments = [self.descriptor().into(), events.as_mut_ptr() as u64, events.len() as u64];
        // SAFETY: the kernel writes only to `events`, which is borrowed for this alone, and every
        // value of its fields is valid.
        let count = unsafe { call(Call::ReadInput, arguments) }?;
        Ok(&events[..count as usize])
    }
}
