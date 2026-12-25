//! Layout of a GUID partition table, shared by the writer and the reader.

use crate::BLOCK_SIZE;

/// 1 MiB, the partition alignment other tools use and flash media prefer.
pub const ALIGNMENT_BLOCKS: u64 = 2048;

pub(super) const ENTRY_COUNT: usize = 128;
pub(super) const ENTRY_SIZE: usize = 128;
pub(super) const ENTRIES_PER_BLOCK: usize = BLOCK_SIZE / ENTRY_SIZE;
pub(super) const ENTRY_BLOCKS: u64 = (ENTRY_COUNT / ENTRIES_PER_BLOCK) as u64;
pub(super) const NAME_OFFSET: usize = 56;
pub(super) const NAME_UNITS: usize = (ENTRY_SIZE - NAME_OFFSET) / 2;

pub(super) const PRIMARY_HEADER_BLOCK: u64 = 1;
pub(super) const PRIMARY_ENTRIES_BLOCK: u64 = 2;
/// First block a partition may use.
pub const FIRST_USABLE_BLOCK: u64 = PRIMARY_ENTRIES_BLOCK + ENTRY_BLOCKS;
/// Blocks at the end of the device taken by the backup table.
pub const BACKUP_BLOCKS: u64 = ENTRY_BLOCKS + 1;
pub(super) const MINIMUM_BLOCKS: u64 = FIRST_USABLE_BLOCK + 1 + BACKUP_BLOCKS;

pub(super) const SIGNATURE: [u8; 8] = *b"EFI PART";
pub(super) const HEADER_SIZE: usize = 92;
pub(super) const HEADER_REVISION: u32 = 0x0001_0000;
pub(super) const HEADER_CRC_OFFSET: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Guid(pub(super) [u8; 16]);

impl Guid {
    pub const EFI_SYSTEM_PARTITION: Self = Self::new(0xc12a_7328_f81f_11d2_ba4b_00a0_c93e_c93b);
    /// Made for this project. A partition with it holds a MarrowFS volume.
    pub const MARROWFS_PARTITION: Self = Self::new(0x2d9b_0c5e_7a41_4f3b_9c06_4d61_7272_6f77);

    /// Takes the digits in the order they are written: `aabbccdd-eeff-...` is `0xaabbccdd_eeff...`.
    pub const fn new(digits: u128) -> Self {
        let mut bytes = digits.to_be_bytes();
        // The first three fields are stored little-endian, the rest in written order.
        bytes.swap(0, 3);
        bytes.swap(1, 2);
        bytes.swap(4, 5);
        bytes.swap(6, 7);
        Self(bytes)
    }

    pub(super) fn is_zero(&self) -> bool {
        self.0 == [0; 16]
    }
}
