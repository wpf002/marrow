//! Protective MBR and GUID partition table.

mod read;

use crc32::{Crc32, checksum};

use crate::{BLOCK_SIZE, Block, BlockDevice, Error, LayoutError, put};

pub use read::{FoundPartition, ReadError, ReadSectors, find_partition};

/// 1 MiB, the partition alignment other tools use and flash media prefer.
pub const ALIGNMENT_BLOCKS: u64 = 2048;

const ENTRY_COUNT: usize = 128;
const ENTRY_SIZE: usize = 128;
const ENTRIES_PER_BLOCK: usize = BLOCK_SIZE / ENTRY_SIZE;
const ENTRY_BLOCKS: u64 = (ENTRY_COUNT / ENTRIES_PER_BLOCK) as u64;
const NAME_OFFSET: usize = 56;
const NAME_UNITS: usize = (ENTRY_SIZE - NAME_OFFSET) / 2;

const PRIMARY_HEADER_BLOCK: u64 = 1;
const PRIMARY_ENTRIES_BLOCK: u64 = 2;
/// First block a partition may use.
pub const FIRST_USABLE_BLOCK: u64 = PRIMARY_ENTRIES_BLOCK + ENTRY_BLOCKS;
/// Blocks at the end of the device taken by the backup table.
pub const BACKUP_BLOCKS: u64 = ENTRY_BLOCKS + 1;
const MINIMUM_BLOCKS: u64 = FIRST_USABLE_BLOCK + 1 + BACKUP_BLOCKS;

const SIGNATURE: [u8; 8] = *b"EFI PART";
const HEADER_SIZE: usize = 92;
const HEADER_REVISION: u32 = 0x0001_0000;
const HEADER_CRC_OFFSET: usize = 16;

const MBR_ENTRY_OFFSET: usize = 446;
const MBR_SIGNATURE_OFFSET: usize = 510;
const MBR_SIGNATURE: [u8; 2] = [0x55, 0xaa];
const MBR_TYPE_GPT_PROTECTIVE: u8 = 0xee;
/// Cylinder 0, head 0, sector 2: the CHS address of block 1.
const MBR_FIRST_CHS: [u8; 3] = [0x00, 0x02, 0x00];
const MBR_LAST_CHS: [u8; 3] = [0xff, 0xff, 0xff];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Guid([u8; 16]);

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

    fn is_zero(&self) -> bool {
        self.0 == [0; 16]
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Partition<'a> {
    pub type_guid: Guid,
    pub unique_guid: Guid,
    pub first_block: u64,
    /// Inclusive.
    pub last_block: u64,
    pub name: &'a str,
}

/// Writes the protective MBR and both copies of the partition table. Nothing is written if the
/// layout is invalid.
pub fn write<D: BlockDevice>(
    device: &mut D,
    disk_guid: Guid,
    partitions: &[Partition<'_>],
) -> Result<(), Error<D::Error>> {
    let block_count = device.block_count();
    validate(block_count, partitions)?;

    let last_block = block_count - 1;
    let backup_entries_block = block_count - BACKUP_BLOCKS;
    let entries_crc = write_entries(device, backup_entries_block, partitions)?;
    let backup = Header {
        block: last_block,
        other_header_block: PRIMARY_HEADER_BLOCK,
        entries_block: backup_entries_block,
    };
    let primary = Header {
        block: PRIMARY_HEADER_BLOCK,
        other_header_block: last_block,
        entries_block: PRIMARY_ENTRIES_BLOCK,
    };
    for header in [backup, primary] {
        let bytes = header.encode(disk_guid, backup_entries_block - 1, entries_crc);
        device.write_blocks(header.block, &bytes).map_err(Error::Device)?;
    }
    device.write_blocks(0, &protective_mbr(block_count)).map_err(Error::Device)
}

fn validate(block_count: u64, partitions: &[Partition<'_>]) -> Result<(), LayoutError> {
    if block_count < MINIMUM_BLOCKS {
        return Err(LayoutError::DeviceTooSmall { blocks: block_count, minimum: MINIMUM_BLOCKS });
    }
    if partitions.len() > ENTRY_COUNT {
        return Err(LayoutError::TooManyPartitions { count: partitions.len() });
    }
    let first_backup_block = block_count - BACKUP_BLOCKS;
    for (index, partition) in partitions.iter().enumerate() {
        if partition.type_guid.is_zero() {
            return Err(LayoutError::UnusedTypeGuid { partition: index });
        }
        if partition.first_block < FIRST_USABLE_BLOCK
            || partition.first_block > partition.last_block
            || partition.last_block >= first_backup_block
        {
            return Err(LayoutError::PartitionOutOfRange { partition: index });
        }
        if partition.name.encode_utf16().count() > NAME_UNITS {
            return Err(LayoutError::NameTooLong { partition: index });
        }
        for (first, earlier) in partitions[..index].iter().enumerate() {
            if earlier.unique_guid == partition.unique_guid {
                return Err(LayoutError::DuplicateGuid { first, second: index });
            }
            if earlier.first_block <= partition.last_block
                && partition.first_block <= earlier.last_block
            {
                return Err(LayoutError::PartitionsOverlap { first, second: index });
            }
        }
    }
    Ok(())
}

/// Writes both copies of the entry array and returns its checksum.
fn write_entries<D: BlockDevice>(
    device: &mut D,
    backup_entries_block: u64,
    partitions: &[Partition<'_>],
) -> Result<u32, Error<D::Error>> {
    let mut crc = Crc32::new();
    let mut remaining = partitions.chunks(ENTRIES_PER_BLOCK);
    for offset in 0..ENTRY_BLOCKS {
        let mut block = [0; BLOCK_SIZE];
        let entries = remaining.next().unwrap_or_default();
        for (slot, partition) in block.chunks_exact_mut(ENTRY_SIZE).zip(entries) {
            encode_entry(slot, partition);
        }
        crc.update(&block);
        for table in [backup_entries_block, PRIMARY_ENTRIES_BLOCK] {
            device.write_blocks(table + offset, &block).map_err(Error::Device)?;
        }
    }
    Ok(crc.finish())
}

fn encode_entry(slot: &mut [u8], partition: &Partition<'_>) {
    slot[..16].copy_from_slice(&partition.type_guid.0);
    slot[16..32].copy_from_slice(&partition.unique_guid.0);
    slot[32..40].copy_from_slice(&partition.first_block.to_le_bytes());
    slot[40..48].copy_from_slice(&partition.last_block.to_le_bytes());
    let units = slot[NAME_OFFSET..].chunks_exact_mut(2);
    for (target, unit) in units.zip(partition.name.encode_utf16()) {
        target.copy_from_slice(&unit.to_le_bytes());
    }
}

struct Header {
    block: u64,
    other_header_block: u64,
    entries_block: u64,
}

impl Header {
    fn encode(&self, disk_guid: Guid, last_usable_block: u64, entries_crc: u32) -> Block {
        let mut block = [0; BLOCK_SIZE];
        put(&mut block, 0, &SIGNATURE);
        put(&mut block, 8, &HEADER_REVISION.to_le_bytes());
        put(&mut block, 12, &(HEADER_SIZE as u32).to_le_bytes());
        put(&mut block, 24, &self.block.to_le_bytes());
        put(&mut block, 32, &self.other_header_block.to_le_bytes());
        put(&mut block, 40, &FIRST_USABLE_BLOCK.to_le_bytes());
        put(&mut block, 48, &last_usable_block.to_le_bytes());
        put(&mut block, 56, &disk_guid.0);
        put(&mut block, 72, &self.entries_block.to_le_bytes());
        put(&mut block, 80, &(ENTRY_COUNT as u32).to_le_bytes());
        put(&mut block, 84, &(ENTRY_SIZE as u32).to_le_bytes());
        put(&mut block, 88, &entries_crc.to_le_bytes());
        // The checksum covers the header with its own field still zero.
        let header_crc = checksum(&block[..HEADER_SIZE]);
        put(&mut block, HEADER_CRC_OFFSET, &header_crc.to_le_bytes());
        block
    }
}

fn protective_mbr(block_count: u64) -> Block {
    let covered_blocks = u32::try_from(block_count - 1).unwrap_or(u32::MAX);
    let mut block = [0; BLOCK_SIZE];
    put(&mut block, MBR_ENTRY_OFFSET + 1, &MBR_FIRST_CHS);
    block[MBR_ENTRY_OFFSET + 4] = MBR_TYPE_GPT_PROTECTIVE;
    put(&mut block, MBR_ENTRY_OFFSET + 5, &MBR_LAST_CHS);
    put(&mut block, MBR_ENTRY_OFFSET + 8, &(PRIMARY_HEADER_BLOCK as u32).to_le_bytes());
    put(&mut block, MBR_ENTRY_OFFSET + 12, &covered_blocks.to_le_bytes());
    put(&mut block, MBR_SIGNATURE_OFFSET, &MBR_SIGNATURE);
    block
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_device::{MemoryDevice, STALE_BYTE, WriteFailed, read_u32, read_u64};

    const BLOCKS: usize = 200;
    const DISK_GUID: Guid = Guid::new(0x0011_2233_4455_6677_8899_aabb_ccdd_eeff);

    fn partition(unique: u128, first_block: u64, last_block: u64) -> Partition<'static> {
        Partition {
            type_guid: Guid::EFI_SYSTEM_PARTITION,
            unique_guid: Guid::new(unique),
            first_block,
            last_block,
            name: "ESP",
        }
    }

    fn refusal(partitions: &[Partition<'_>]) -> LayoutError {
        let mut device = MemoryDevice::new(BLOCKS);
        let Err(Error::Layout(error)) = write(&mut device, DISK_GUID, partitions) else {
            panic!("the layout was accepted");
        };
        assert!(device.bytes.iter().all(|&byte| byte == STALE_BYTE));
        error
    }

    #[test]
    fn guids_use_the_mixed_endian_disk_order() {
        assert_eq!(
            Guid::EFI_SYSTEM_PARTITION.0,
            [
                0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e,
                0xc9, 0x3b
            ]
        );
    }

    #[test]
    fn headers_point_at_each_other_and_carry_valid_checksums() {
        let mut device = MemoryDevice::new(BLOCKS);
        write(&mut device, DISK_GUID, &[partition(1, 40, 100)]).unwrap();
        for (block, other, entries) in [(1, 199, 2), (199, 1, 167)] {
            let mut header = device.block(block).to_vec();
            assert_eq!(&header[..8], b"EFI PART");
            assert_eq!(read_u64(&header, 24), block);
            assert_eq!(read_u64(&header, 32), other);
            assert_eq!(read_u64(&header, 40), 34);
            assert_eq!(read_u64(&header, 48), 166);
            assert_eq!(read_u64(&header, 72), entries);
            let start = usize::try_from(entries).unwrap() * BLOCK_SIZE;
            let table = &device.bytes[start..start + ENTRY_COUNT * ENTRY_SIZE];
            assert_eq!(read_u32(&header, 88), checksum(table));
            let stored = read_u32(&header, HEADER_CRC_OFFSET);
            header[HEADER_CRC_OFFSET..HEADER_CRC_OFFSET + 4].fill(0);
            assert_eq!(stored, checksum(&header[..HEADER_SIZE]));
        }
    }

    #[test]
    fn entries_hold_the_range_and_a_utf16_name() {
        let mut device = MemoryDevice::new(BLOCKS);
        write(&mut device, DISK_GUID, &[partition(1, 40, 100)]).unwrap();
        let entry = &device.block(PRIMARY_ENTRIES_BLOCK)[..ENTRY_SIZE];
        assert_eq!(read_u64(entry, 32), 40);
        assert_eq!(read_u64(entry, 40), 100);
        assert_eq!(&entry[NAME_OFFSET..NAME_OFFSET + 8], b"E\0S\0P\0\0\0");
    }

    #[test]
    fn the_mbr_covers_the_disk_with_one_protective_entry() {
        let mut device = MemoryDevice::new(BLOCKS);
        write(&mut device, DISK_GUID, &[]).unwrap();
        let mbr = device.block(0);
        assert_eq!(mbr[450], 0xee);
        assert_eq!(read_u32(mbr, 454), 1);
        assert_eq!(read_u32(mbr, 458), 199);
        assert!(mbr[462..510].iter().all(|&byte| byte == 0));
        assert_eq!(&mbr[510..], &[0x55, 0xaa]);
        assert_eq!(read_u32(&protective_mbr(1 << 40), 458), u32::MAX);
    }

    #[test]
    fn invalid_layouts_are_refused_before_anything_is_written() {
        let out_of_range = LayoutError::PartitionOutOfRange { partition: 0 };
        assert_eq!(refusal(&[partition(1, 33, 100)]), out_of_range);
        assert_eq!(refusal(&[partition(1, 100, 99)]), out_of_range);
        assert_eq!(refusal(&[partition(1, 100, 167)]), out_of_range);
        assert_eq!(
            refusal(&[partition(1, 40, 60), partition(2, 60, 80)]),
            LayoutError::PartitionsOverlap { first: 0, second: 1 }
        );
        assert_eq!(
            refusal(&[partition(1, 40, 59), partition(1, 60, 80)]),
            LayoutError::DuplicateGuid { first: 0, second: 1 }
        );
        let unused = Partition { type_guid: Guid::new(0), ..partition(1, 40, 60) };
        assert_eq!(refusal(&[unused]), LayoutError::UnusedTypeGuid { partition: 0 });
        let long_name = "x".repeat(37);
        let named = Partition { name: &long_name, ..partition(1, 40, 60) };
        assert_eq!(refusal(&[named]), LayoutError::NameTooLong { partition: 0 });
        assert_eq!(
            refusal(&[partition(1, 40, 60); 129]),
            LayoutError::TooManyPartitions { count: 129 }
        );
    }

    #[test]
    fn the_smallest_device_has_one_usable_block() {
        let mut device = MemoryDevice::new(68);
        assert_eq!(write(&mut device, DISK_GUID, &[partition(1, 34, 34)]), Ok(()));
        let mut too_small = MemoryDevice::new(67);
        assert_eq!(
            write(&mut too_small, DISK_GUID, &[]),
            Err(Error::Layout(LayoutError::DeviceTooSmall { blocks: 67, minimum: 68 }))
        );
    }

    #[test]
    fn device_errors_are_returned() {
        let mut device = MemoryDevice::new(BLOCKS);
        device.fails = true;
        assert_eq!(write(&mut device, DISK_GUID, &[]), Err(Error::Device(WriteFailed)));
    }
}
