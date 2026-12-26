//! Messages between programs.

use crate::files::File;
use crate::shared_memory::SharedMemory;
use crate::system::{call, make_pair};
use abi::limits::MESSAGE_BYTES;
use abi::{Call, Error};

const NOTHING_ATTACHED: u32 = u32::MAX;

/// One end of a channel. Dropping it closes it.
#[derive(Debug)]
pub struct Channel(File);

/// A message that has arrived.
pub struct Message {
    bytes: [u8; MESSAGE_BYTES],
    length: usize,
    pub attached: Option<SharedMemory>,
}

impl Message {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
}

impl Channel {
    /// Makes a channel and returns its two ends.
    pub fn pair() -> Result<(Self, Self), Error> {
        // SAFETY: the kernel writes only a pair to the address, which is there for this alone.
        let ends = make_pair(|address| unsafe { call(Call::CreateChannel, [address]) })?;
        Ok((Self::from_descriptor(ends.first), Self::from_descriptor(ends.second)))
    }

    /// Takes over an open descriptor, for example one that the program was started with.
    pub fn from_descriptor(descriptor: u32) -> Self {
        Self(File::from_descriptor(descriptor))
    }

    pub fn descriptor(&self) -> u32 {
        self.0.descriptor() as u32
    }

    /// Never waits. [`Error::WouldBlock`] means that the other end has yet to receive others, and
    /// [`Error::BrokenPipe`] that nobody has it any more.
    pub fn send(&self, message: &[u8], attached: Option<&SharedMemory>) -> Result<(), Error> {
        let attached = attached.map_or(NOTHING_ATTACHED, SharedMemory::descriptor);
        let (address, length) = (message.as_ptr() as u64, message.len() as u64);
        // SAFETY: the kernel only reads the message.
        unsafe { call(Call::Send, [self.descriptor().into(), address, length, attached.into()]) }
            .map(drop)
    }

    /// Never waits. [`Error::WouldBlock`] means that there is no message yet, and
    /// [`Error::BrokenPipe`] that none can come any more.
    pub fn receive(&self) -> Result<Message, Error> {
        let mut bytes = [0; MESSAGE_BYTES];
        let mut attached = NOTHING_ATTACHED;
        let arguments =
            [self.descriptor().into(), bytes.as_mut_ptr() as u64, &raw mut attached as u64];
        // SAFETY: the kernel writes only to `bytes` and `attached`, which are there for this alone.
        let length = unsafe { call(Call::Receive, arguments) }? as usize;
        let has_attached = attached != NOTHING_ATTACHED;
        let attached = has_attached.then(|| SharedMemory::from_descriptor(attached));
        Ok(Message { bytes, length, attached })
    }
}
