//! Finds a partition in a table that anyone can have written.

use core::fmt;

use crc32::{Crc32, checksum};

use super::format::{
    ENTRY_SIZE, Guid, HEADER_CRC_OFFSET, HEADER_REVISION, HEADER_SIZE, PRIMARY_HEADER_BLOCK,
    SIGNATURE,
};

/// Tables that people make have 128 entries.
const MAXIMUM_ENTRY_COUNT: u32 = 1024;
const SECTOR_SIZES: core::ops::RangeInclusive<usize> = 512..=4096;

pub trait ReadSectors {
    type Error;

    /// A power of two from 512 to 4096.
    fn sector_size(&self) -> usize;

    fn sector_count(&self) -> u64;

    /// `sector` is below `sector_count`, and `buffer` holds one sector.
    fn read_sector(&mut self, sector: u64, buffer: &mut [u8]) -> Result<(), Self::Error>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FoundPartition {
    /// Counted from 1, with the unused entries.
    pub number: u32,
    pub type_guid: Guid,
    pub unique_guid: Guid,
    pub first_sector: u64,
    pub sector_count: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadError<E> {
    Device(E),
    /// The device has sectors of an unsupported size, or the buffer has another size.
    SectorSize,
    /// There is a partition table, but neither copy is valid.
    Damaged,
}

impl<E: fmt::Display> fmt::Display for ReadError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Device(error) => write!(formatter, "device read failed: {error}"),
            Self::SectorSize => formatter.write_str("the sector size isn't supported"),
            Self::Damaged => formatter.write_str("the partition table is damaged"),
        }
    }
}

impl<E: core::error::Error> core::error::Error for ReadError<E> {}

/// Why one copy of the table can't be used.
enum Unusable<E> {
    Device(E),
    Missing,
    Damaged {
        /// Where the header says that the other copy is, if the header itself is right.
        other_header: Option<u64>,
    },
}

/// Finds the first partition with `type_guid`. It looks at the primary table, and at the backup if
/// that one isn't valid. `buffer` holds one sector. A device without a table has no partitions.
pub fn find_partition<D: ReadSectors>(
    device: &mut D,
    type_guid: Guid,
    buffer: &mut [u8],
) -> Result<Option<FoundPartition>, ReadError<D::Error>> {
    let sector_size = device.sector_size();
    if !SECTOR_SIZES.contains(&sector_size)
        || !sector_size.is_power_of_two()
        || buffer.len() != sector_size
    {
        return Err(ReadError::SectorSize);
    }
    let last_sector = device.sector_count().saturating_sub(1);
    let mut problem = None;
    let mut next = Some(PRIMARY_HEADER_BLOCK);
    let mut fallback = Some(last_sector);
    while let Some(sector) = next.take().or_else(|| fallback.take()) {
        if sector < PRIMARY_HEADER_BLOCK || sector > last_sector {
            continue;
        }
        match read_table(device, sector, type_guid, buffer) {
            Ok(found) => return Ok(found),
            Err(Unusable::Missing) => {}
            Err(Unusable::Device(error)) => {
                problem.get_or_insert(ReadError::Device(error));
            }
            Err(Unusable::Damaged { other_header }) => {
                problem.get_or_insert(ReadError::Damaged);
                // The end of the disk is elsewhere if an image was copied to a larger one.
                if sector == PRIMARY_HEADER_BLOCK {
                    next = other_header.filter(|&other| other > sector && other < last_sector);
                }
            }
        }
    }
    problem.map_or(Ok(None), Err)
}

fn read_table<D: ReadSectors>(
    device: &mut D,
    header_sector: u64,
    type_guid: Guid,
    buffer: &mut [u8],
) -> Result<Option<FoundPartition>, Unusable<D::Error>> {
    device.read_sector(header_sector, buffer).map_err(Unusable::Device)?;
    if !buffer.starts_with(&SIGNATURE) {
        return Err(Unusable::Missing);
    }
    let table = Table::decode(buffer, header_sector, device.sector_count())
        .ok_or(Unusable::Damaged { other_header: None })?;
    let damaged = Unusable::Damaged { other_header: Some(table.other_header) };

    let mut found = None;
    let mut crc = Crc32::new();
    table.visit(device, buffer, |bytes, number| {
        crc.update(bytes);
        if found.is_none() && bytes[..16] == type_guid.0 {
            found = Some(Range::decode(bytes, number));
        }
    })?;
    if crc.finish() != table.entries_crc {
        return Err(damaged);
    }
    let Some(range) = found else { return Ok(None) };
    if range.first > range.last
        || range.first < table.first_usable
        || range.last > table.last_usable
    {
        return Err(damaged);
    }
    let mut overlaps = false;
    table.visit(device, buffer, |bytes, number| {
        let other = Range::decode(bytes, number);
        let is_used = bytes[..16] != [0; 16] && other.number != range.number;
        overlaps |= is_used && other.first <= range.last && range.first <= other.last;
    })?;
    if overlaps {
        return Err(damaged);
    }
    Ok(Some(FoundPartition {
        number: range.number,
        type_guid,
        unique_guid: range.unique_guid,
        first_sector: range.first,
        sector_count: range.last - range.first + 1,
    }))
}

/// A partition as its entry describes it.
#[derive(Clone, Copy)]
struct Range {
    number: u32,
    unique_guid: Guid,
    first: u64,
    last: u64,
}

impl Range {
    fn decode(entry: &[u8], number: u32) -> Self {
        let mut unique_guid = [0; 16];
        unique_guid.copy_from_slice(&entry[16..32]);
        Self {
            number,
            unique_guid: Guid(unique_guid),
            first: read_u64(entry, 32),
            last: read_u64(entry, 40),
        }
    }
}

/// What a valid header says about its table. All sectors with entries exist.
struct Table {
    other_header: u64,
    first_usable: u64,
    last_usable: u64,
    entries_sector: u64,
    entry_count: u32,
    entry_size: usize,
    entries_crc: u32,
}

impl Table {
    fn decode(sector: &mut [u8], header_sector: u64, sector_count: u64) -> Option<Self> {
        let header_size = usize::try_from(read_u32(sector, 12)).ok()?;
        if !(HEADER_SIZE..=sector.len()).contains(&header_size) {
            return None;
        }
        let stored_crc = read_u32(sector, HEADER_CRC_OFFSET);
        sector[HEADER_CRC_OFFSET..HEADER_CRC_OFFSET + 4].fill(0);
        if checksum(&sector[..header_size]) != stored_crc
            || read_u32(sector, 8) != HEADER_REVISION
            || read_u64(sector, 24) != header_sector
        {
            return None;
        }
        let table = Self {
            other_header: read_u64(sector, 32),
            first_usable: read_u64(sector, 40),
            last_usable: read_u64(sector, 48),
            entries_sector: read_u64(sector, 72),
            entry_count: read_u32(sector, 80),
            entry_size: usize::try_from(read_u32(sector, 84)).ok()?,
            entries_crc: read_u32(sector, 88),
        };
        if !(1..=MAXIMUM_ENTRY_COUNT).contains(&table.entry_count)
            || !(ENTRY_SIZE..=sector.len()).contains(&table.entry_size)
            || !table.entry_size.is_power_of_two()
        {
            return None;
        }
        let entries_per_sector = (sector.len() / table.entry_size) as u32;
        let entry_sectors = u64::from(table.entry_count.div_ceil(entries_per_sector));
        let entries_last = table.entries_sector.checked_add(entry_sectors - 1)?;
        let is_usable = |sector: u64| (table.first_usable..=table.last_usable).contains(&sector);
        let entries_in_usable_part =
            table.entries_sector <= table.last_usable && table.first_usable <= entries_last;
        let is_valid = table.entries_sector > PRIMARY_HEADER_BLOCK
            && entries_last < sector_count
            && table.last_usable < sector_count
            && !is_usable(0)
            && !is_usable(PRIMARY_HEADER_BLOCK)
            && !is_usable(header_sector)
            && !entries_in_usable_part;
        is_valid.then_some(table)
    }

    /// Calls `visit` with the bytes and the number of each entry.
    fn visit<D: ReadSectors>(
        &self,
        device: &mut D,
        buffer: &mut [u8],
        mut visit: impl FnMut(&[u8], u32),
    ) -> Result<(), Unusable<D::Error>> {
        let mut numbers = 1..=self.entry_count;
        let mut sector = self.entries_sector;
        while !numbers.is_empty() {
            device.read_sector(sector, buffer).map_err(Unusable::Device)?;
            for (entry, number) in buffer.chunks_exact(self.entry_size).zip(&mut numbers) {
                visit(entry, number);
            }
            sector += 1;
        }
        Ok(())
    }
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    let mut number = [0; 4];
    number.copy_from_slice(&bytes[offset..offset + 4]);
    u32::from_le_bytes(number)
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    let mut number = [0; 8];
    number.copy_from_slice(&bytes[offset..offset + 8]);
    u64::from_le_bytes(number)
}

#[cfg(test)]
mod tests;
