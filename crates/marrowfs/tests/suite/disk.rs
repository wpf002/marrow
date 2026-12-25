use std::fmt;

use marrowfs::{BLOCK_SIZE, BlockDevice, VolumeId, format};

pub const SECTOR_SIZE: usize = 512;
pub const ID: VolumeId = VolumeId(*b"a volume to test");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskError {
    Failed,
    WritesLost,
}

impl fmt::Display for DiskError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

#[derive(Clone, Debug)]
pub struct Write {
    pub first_block: u64,
    pub data: Vec<u8>,
}

impl Write {
    pub fn apply(&self, bytes: &mut [u8]) {
        self.apply_sectors(bytes, self.data.len() / SECTOR_SIZE);
    }

    /// Writes only the first sectors, as if the power went out then.
    pub fn apply_sectors(&self, bytes: &mut [u8], sectors: usize) {
        let start = self.first_block as usize * BLOCK_SIZE;
        let length = sectors * SECTOR_SIZE;
        bytes[start..start + length].copy_from_slice(&self.data[..length]);
    }
}

#[derive(Clone, Debug)]
pub enum Event {
    Write(Write),
    Flush,
    /// The disk has forgotten all pending writes but these.
    Lost(Vec<Write>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The request does nothing.
    Refused,
    /// A write puts half of its data on the disk before it fails. Other requests do nothing.
    Torn,
    /// The request is carried out, and then reported as failed.
    Done,
    /// The disk forgets half of the writes since the last flush.
    WritesLost,
}

/// Which requests fail, counted from the moment the faults are set.
#[derive(Clone, Copy, Debug)]
pub struct Faults {
    pub first: u64,
    pub count: u64,
    pub fault: Fault,
}

/// A disk with a volatile write cache.
#[derive(Clone)]
pub struct Disk {
    /// What reads return.
    pub bytes: Vec<u8>,
    /// What a loss of power leaves if none of the pending writes arrives.
    pub durable: Vec<u8>,
    /// Writes since the last flush.
    pub pending: Vec<Write>,
    /// Everything since the last `start_recording`.
    pub events: Option<Vec<Event>>,
    pub requests: u64,
    pub faults: Option<Faults>,
}

impl Disk {
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        Self {
            durable: bytes.clone(),
            bytes,
            pending: Vec::new(),
            events: None,
            requests: 0,
            faults: None,
        }
    }

    pub fn formatted(blocks: usize) -> Self {
        // Old contents must never be taken for those of the volume.
        let mut disk = Self::from_bytes(vec![0xa5; blocks * BLOCK_SIZE]);
        format(&mut disk, ID).unwrap();
        disk
    }

    pub fn start_recording(&mut self) {
        self.events = Some(Vec::new());
    }

    pub fn set_faults(&mut self, first: u64, count: u64, fault: Fault) {
        self.requests = 0;
        self.faults = Some(Faults { first, count, fault });
    }

    /// Counts a request and returns the fault that it meets.
    fn next_fault(&mut self) -> Option<Fault> {
        let number = self.requests;
        self.requests += 1;
        let faults = self.faults?;
        let is_hit = number >= faults.first && number - faults.first < faults.count;
        is_hit.then_some(faults.fault)
    }

    fn lose_writes(&mut self) -> DiskError {
        let number = self.requests as usize;
        let writes = self.pending.drain(..).enumerate();
        let survivors: Vec<Write> = writes
            .filter(|(index, _)| (index + number).is_multiple_of(2))
            .map(|(_, write)| write)
            .collect();
        survivors.iter().for_each(|write| write.apply(&mut self.durable));
        self.bytes.copy_from_slice(&self.durable);
        if let Some(events) = &mut self.events {
            events.push(Event::Lost(survivors));
        }
        DiskError::WritesLost
    }

    fn check_range(&self, first_block: u64, length: usize) {
        assert!(length > 0 && length.is_multiple_of(BLOCK_SIZE));
        let end = first_block.checked_add((length / BLOCK_SIZE) as u64).unwrap();
        assert!(end <= self.block_count(), "blocks {first_block} to {end}");
    }

    fn store(&mut self, write: Write, sectors: usize) {
        write.apply_sectors(&mut self.bytes, sectors);
        let data = write.data[..sectors * SECTOR_SIZE].to_vec();
        let write = Write { data, ..write };
        if let Some(events) = &mut self.events {
            events.push(Event::Write(write.clone()));
        }
        self.pending.push(write);
    }
}

impl BlockDevice for Disk {
    type Error = DiskError;

    fn block_count(&self) -> u64 {
        (self.bytes.len() / BLOCK_SIZE) as u64
    }

    fn read(&mut self, first_block: u64, buffer: &mut [u8]) -> Result<(), DiskError> {
        self.check_range(first_block, buffer.len());
        match self.next_fault() {
            None => {
                let start = first_block as usize * BLOCK_SIZE;
                buffer.copy_from_slice(&self.bytes[start..start + buffer.len()]);
                Ok(())
            }
            Some(Fault::WritesLost) => Err(self.lose_writes()),
            Some(_) => {
                buffer.fill(0x77);
                Err(DiskError::Failed)
            }
        }
    }

    fn write(&mut self, first_block: u64, data: &[u8]) -> Result<(), DiskError> {
        self.check_range(first_block, data.len());
        let write = Write { first_block, data: data.to_vec() };
        let sectors = data.len() / SECTOR_SIZE;
        match self.next_fault() {
            None => {
                self.store(write, sectors);
                Ok(())
            }
            Some(Fault::WritesLost) => Err(self.lose_writes()),
            Some(fault) => {
                match fault {
                    Fault::Torn => self.store(write, sectors / 2),
                    Fault::Done => self.store(write, sectors),
                    Fault::Refused | Fault::WritesLost => {}
                }
                Err(DiskError::Failed)
            }
        }
    }

    fn flush(&mut self) -> Result<(), DiskError> {
        let fault = self.next_fault();
        if fault == Some(Fault::WritesLost) {
            return Err(self.lose_writes());
        }
        if fault.is_none() || fault == Some(Fault::Done) {
            for write in self.pending.drain(..) {
                write.apply(&mut self.durable);
            }
            if let Some(events) = &mut self.events {
                events.push(Event::Flush);
            }
        }
        if fault.is_some() { Err(DiskError::Failed) } else { Ok(()) }
    }
}
