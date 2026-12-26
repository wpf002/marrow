//! What the numbers that programs use for files, terminals, pipes and sockets stand for.
//!
//! A process has a table of [`Descriptor`]s. Each is a reference to something that several processes
//! can share, and that goes away with the last reference.

pub mod channel;
pub mod pipe;

#[cfg(target_os = "none")]
pub mod display;
#[cfg(target_os = "none")]
pub mod poll;

use crate::fs::open_files::OpenFileId;
use crate::memory::objects::ObjectId;
#[cfg(target_os = "none")]
use crate::net::sockets::Socket;
use crate::terminal::TerminalId;
use abi::Error;
use abi::limits::OPEN_FILES;
use channel::ChannelEnd;
use pipe::PipeId;

#[cfg(target_os = "none")]
mod shared;
#[cfg(target_os = "none")]
pub use shared::*;

/// A copy is another reference only after `retain`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Descriptor {
    File(OpenFileId),
    /// The side of a terminal that programs have.
    Terminal(TerminalId),
    TerminalWindow(TerminalId),
    PipeReader(PipeId),
    PipeWriter(PipeId),
    Channel(ChannelEnd),
    SharedMemory(ObjectId),
    /// There is only one.
    Display,
    #[cfg(target_os = "none")]
    Socket(Socket),
}

/// The descriptors of a process, which are indexes.
pub struct Descriptors([Option<Descriptor>; OPEN_FILES]);

impl Descriptors {
    pub const EMPTY: Self = Self([None; OPEN_FILES]);

    /// Those of a new process.
    pub fn starting_with(first: [Option<Descriptor>; 3]) -> Self {
        let mut descriptors = Self::EMPTY;
        descriptors.0[..first.len()].copy_from_slice(&first);
        descriptors
    }

    pub fn has_room_for(&self, count: usize) -> bool {
        self.0.iter().filter(|entry| entry.is_none()).count() >= count
    }

    /// Returns the lowest free number.
    pub fn insert(&mut self, descriptor: Descriptor) -> Result<u32, Error> {
        let free = self.0.iter().position(Option::is_none).ok_or(Error::LimitReached)?;
        self.0[free] = Some(descriptor);
        Ok(free as u32)
    }

    pub fn get(&self, number: u64) -> Result<Descriptor, Error> {
        let index = usize::try_from(number).map_err(|_| Error::BadDescriptor)?;
        self.0.get(index).copied().flatten().ok_or(Error::BadDescriptor)
    }

    /// Makes the number free. The caller takes over the reference.
    pub fn take(&mut self, number: u64) -> Result<Descriptor, Error> {
        let descriptor = self.get(number)?;
        self.0[number as usize] = None;
        Ok(descriptor)
    }

    pub fn iter(&self) -> impl Iterator<Item = Descriptor> {
        self.0.iter().copied().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TERMINAL: Descriptor = Descriptor::Terminal(TerminalId::MACHINE);

    #[test]
    fn the_lowest_free_number_is_used() {
        let mut descriptors = Descriptors::EMPTY;
        for expected in 0..OPEN_FILES as u32 {
            assert!(descriptors.has_room_for(OPEN_FILES - expected as usize));
            assert!(!descriptors.has_room_for(OPEN_FILES - expected as usize + 1));
            assert_eq!(descriptors.insert(TERMINAL), Ok(expected));
        }
        assert_eq!(descriptors.insert(TERMINAL), Err(Error::LimitReached));
        for number in [20, 7] {
            assert_eq!(descriptors.take(number), Ok(TERMINAL));
            assert_eq!(descriptors.take(number), Err(Error::BadDescriptor));
            assert_eq!(descriptors.get(number), Err(Error::BadDescriptor));
        }
        assert_eq!(descriptors.insert(TERMINAL), Ok(7));
        assert_eq!(descriptors.insert(TERMINAL), Ok(20));
        for wrong in [OPEN_FILES as u64, 1 << 32, u64::MAX] {
            assert_eq!(descriptors.get(wrong), Err(Error::BadDescriptor));
            assert_eq!(descriptors.take(wrong), Err(Error::BadDescriptor));
        }
    }

    #[test]
    fn a_new_process_can_lack_the_ones_in_the_middle() {
        let terminal = Some(TERMINAL);
        let mut descriptors = Descriptors::starting_with([terminal, None, terminal]);
        assert_eq!(descriptors.get(1), Err(Error::BadDescriptor));
        assert_eq!(descriptors.iter().count(), 2);
        assert_eq!(descriptors.insert(TERMINAL), Ok(1));
        assert_eq!(descriptors.insert(TERMINAL), Ok(3));
    }
}
