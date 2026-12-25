use super::*;
use crate::gpt::format::BACKUP_BLOCKS;
use crate::gpt::write::{Partition, write};
use crate::test_device::MemoryDevice;

const SECTORS: usize = 300;
const LAST: usize = SECTORS - 1;
const WANTED: Guid = Guid::MARROWFS_PARTITION;

#[derive(Debug, PartialEq, Eq)]
struct Unreadable(u64);

struct Disk {
    bytes: Vec<u8>,
    sector_size: usize,
    unreadable: Vec<u64>,
}

impl ReadSectors for Disk {
    type Error = Unreadable;

    fn sector_size(&self) -> usize {
        self.sector_size
    }

    fn sector_count(&self) -> u64 {
        (self.bytes.len() / self.sector_size) as u64
    }

    fn read_sector(&mut self, sector: u64, buffer: &mut [u8]) -> Result<(), Unreadable> {
        if self.unreadable.contains(&sector) {
            return Err(Unreadable(sector));
        }
        let start = usize::try_from(sector).unwrap() * self.sector_size;
        buffer.copy_from_slice(&self.bytes[start..start + self.sector_size]);
        Ok(())
    }
}

impl Disk {
    fn find(&mut self) -> Result<Option<FoundPartition>, ReadError<Unreadable>> {
        let mut buffer = vec![0; self.sector_size];
        find_partition(self, WANTED, &mut buffer)
    }

    fn sector(&mut self, sector: usize) -> &mut [u8] {
        &mut self.bytes[sector * self.sector_size..][..self.sector_size]
    }

    /// Changes both headers and repairs their checksums.
    fn change_headers(&mut self, change: impl Fn(&mut [u8])) {
        for sector in [1, LAST] {
            let header = self.sector(sector);
            change(header);
            repair(header);
        }
    }

    /// Changes an entry in both tables and repairs all checksums.
    fn change_entry(&mut self, index: usize, change: impl Fn(&mut [u8])) {
        for (header, entries) in [(1, 2), (LAST, SECTORS - BACKUP_BLOCKS as usize)] {
            let table = &mut self.bytes[entries * 512..][..128 * ENTRY_SIZE];
            change(&mut table[index * ENTRY_SIZE..][..ENTRY_SIZE]);
            let crc = checksum(table);
            self.sector(header)[88..92].copy_from_slice(&crc.to_le_bytes());
            repair(self.sector(header));
        }
    }
}

fn repair(header: &mut [u8]) {
    header[16..20].fill(0);
    let crc = checksum(&header[..HEADER_SIZE]);
    header[16..20].copy_from_slice(&crc.to_le_bytes());
}

fn partition(
    type_guid: Guid,
    unique: u128,
    first_block: u64,
    last_block: u64,
) -> Partition<'static> {
    Partition { type_guid, unique_guid: Guid::new(unique), first_block, last_block, name: "" }
}

fn disk() -> Disk {
    let mut device = MemoryDevice::new(SECTORS);
    let partitions = [
        partition(Guid::EFI_SYSTEM_PARTITION, 1, 40, 99),
        partition(WANTED, 2, 100, 149),
        partition(WANTED, 3, 150, 199),
    ];
    write(&mut device, Guid::new(9), &partitions).unwrap();
    Disk { bytes: device.bytes, sector_size: 512, unreadable: Vec::new() }
}

fn wanted() -> FoundPartition {
    FoundPartition {
        number: 2,
        type_guid: WANTED,
        unique_guid: Guid::new(2),
        first_sector: 100,
        sector_count: 50,
    }
}

#[test]
fn the_first_partition_of_the_type_is_found() {
    assert_eq!(disk().find(), Ok(Some(wanted())));
    let mut buffer = [0; 512];
    assert_eq!(find_partition(&mut disk(), Guid::new(77), &mut buffer), Ok(None));
}

#[test]
fn the_backup_stands_in_for_a_damaged_or_unreadable_table() {
    for sector in [1, 2, 33] {
        let mut damaged = disk();
        damaged.sector(sector)[60] ^= 1;
        assert_eq!(damaged.find(), Ok(Some(wanted())), "sector {sector}");
        let mut unreadable = disk();
        unreadable.unreadable.push(sector as u64);
        assert_eq!(unreadable.find(), Ok(Some(wanted())), "sector {sector}");
    }
    let mut on_larger_disk = disk();
    on_larger_disk.bytes.extend([0; 100 * 512]);
    on_larger_disk.sector(2)[0] ^= 1;
    assert_eq!(on_larger_disk.find(), Ok(Some(wanted())));
}

#[test]
fn a_damaged_disk_is_told_from_one_without_a_table() {
    let mut damaged = disk();
    damaged.sector(1)[60] ^= 1;
    damaged.sector(LAST)[60] ^= 1;
    assert_eq!(damaged.find(), Err(ReadError::Damaged));
    let mut unreadable = disk();
    unreadable.unreadable.extend([1, LAST as u64]);
    assert_eq!(unreadable.find(), Err(ReadError::Device(Unreadable(1))));
    for size in [0, 512, 1024, 1536, 100 * 512] {
        let mut empty = Disk { bytes: vec![0; size], sector_size: 512, unreadable: Vec::new() };
        assert_eq!(empty.find(), Ok(None), "{size} bytes");
    }
}

#[test]
fn large_sectors_hold_the_same_table() {
    let mut small = disk();
    let mut large =
        Disk { bytes: vec![0; SECTORS * 4096], sector_size: 4096, unreadable: Vec::new() };
    let table = small.bytes[2 * 512..34 * 512].to_vec();
    large.bytes[2 * 4096..][..table.len()].copy_from_slice(&table);
    let header = small.sector(1)[..HEADER_SIZE].to_vec();
    large.sector(1)[..HEADER_SIZE].copy_from_slice(&header);
    assert_eq!(large.find(), Ok(Some(wanted())));
    let mut buffer = [0; 512];
    assert_eq!(find_partition(&mut large, WANTED, &mut buffer), Err(ReadError::SectorSize));
}

#[test]
fn impossible_headers_are_refused_behind_a_right_checksum() {
    let fields: [(usize, u64, usize); 13] = [
        (8, 0x0002_0000, 4),
        (12, 91, 4),
        (12, 513, 4),
        (24, 5, 8),
        (40, 1, 8),
        (48, SECTORS as u64, 8),
        (48, u64::MAX, 8),
        (72, 1, 8),
        (72, u64::MAX, 8),
        (72, 290, 8),
        (80, 0, 4),
        (80, u32::MAX as u64, 4),
        (84, 64, 4),
    ];
    for (offset, value, width) in fields {
        let mut disk = disk();
        disk.change_headers(|header| {
            header[offset..offset + width].copy_from_slice(&value.to_le_bytes()[..width]);
        });
        assert_eq!(disk.find(), Err(ReadError::Damaged), "{value:#x} at {offset}");
    }
}

#[test]
fn partitions_outside_the_disk_or_over_another_are_refused() {
    let ranges = [(150, 149), (33, 149), (100, 299), (100, u64::MAX), (0, 149), (99, 149)];
    for (first, last) in ranges.into_iter().chain([(100, 150), (100, 260)]) {
        let mut disk = disk();
        disk.change_entry(1, |entry| {
            entry[32..40].copy_from_slice(&u64::to_le_bytes(first));
            entry[40..48].copy_from_slice(&u64::to_le_bytes(last));
        });
        assert_eq!(disk.find(), Err(ReadError::Damaged), "{first} to {last}");
    }
}

#[test]
fn any_header_with_a_right_checksum_gives_a_partition_on_the_disk_or_none() {
    let mut state = 1_u32;
    let mut random = |end: usize| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 8) as usize % end
    };
    for _ in 0..5000 {
        let mut disk = disk();
        let (offset, value, bit) = (8 + random(84), random(256) as u8, random(8));
        disk.change_headers(|header| {
            header[offset] = if bit < 4 { value } else { header[offset] ^ 1 << bit };
        });
        let (offset, value) = (random(ENTRY_SIZE), random(256) as u8);
        disk.change_entry(random(4), |entry| entry[offset] = value);
        if let Ok(Some(found)) = disk.find() {
            let end = found.first_sector.checked_add(found.sector_count).unwrap();
            assert!(found.first_sector >= 34 && found.sector_count > 0 && end <= 267, "{found:?}");
        }
    }
}
