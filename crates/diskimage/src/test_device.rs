use crate::{BLOCK_SIZE, BlockDevice};

/// Filled with a non-zero pattern so that tests notice blocks the writer forgot to clear.
pub(crate) const STALE_BYTE: u8 = 0xa5;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct WriteFailed;

pub(crate) struct MemoryDevice {
    pub(crate) bytes: Vec<u8>,
    pub(crate) fails: bool,
}

impl MemoryDevice {
    pub(crate) fn new(block_count: usize) -> Self {
        Self { bytes: vec![STALE_BYTE; block_count * BLOCK_SIZE], fails: false }
    }

    pub(crate) fn block(&self, index: u64) -> &[u8] {
        let start = usize::try_from(index).unwrap() * BLOCK_SIZE;
        &self.bytes[start..start + BLOCK_SIZE]
    }
}

impl BlockDevice for MemoryDevice {
    type Error = WriteFailed;

    fn block_count(&self) -> u64 {
        (self.bytes.len() / BLOCK_SIZE) as u64
    }

    fn write_blocks(&mut self, first_block: u64, data: &[u8]) -> Result<(), WriteFailed> {
        assert!(!data.is_empty() && data.len().is_multiple_of(BLOCK_SIZE));
        if self.fails {
            return Err(WriteFailed);
        }
        let start = usize::try_from(first_block).unwrap() * BLOCK_SIZE;
        self.bytes[start..start + data.len()].copy_from_slice(data);
        Ok(())
    }
}

pub(crate) fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
}

pub(crate) fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

pub(crate) fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}
