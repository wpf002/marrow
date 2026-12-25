//! Finds hardware through the firmware's ACPI tables: here the local APIC and the reference clock, in
//! [`devices`] what drivers need.
//!
//! The `acpi` crate trusts lengths in the tables, so everything it relies on is checked here first.

mod devices;

pub use devices::{
    DeviceHardware, IoApicLocation, LegacyInterrupt, PciSegment, find_device_hardware,
};

use crate::memory::memory_map::is_all_memory;
use acpi::address::AddressSpace;
use acpi::fadt::Fadt;
use acpi::madt::Madt;
use acpi::sdt::SdtHeader;
use acpi::{AcpiHandler, AcpiTable, AcpiTables, PhysicalMapping};
use bootinfo::MemoryRegion;
use core::fmt;
use core::ptr::{NonNull, with_exposed_provenance};

const ROOT_POINTER_SIZE: usize = 36;
const ROOT_POINTER_REVISION: usize = 15;
const ROOT_POINTER_RSDT: usize = 16;
const ROOT_POINTER_LENGTH: usize = 20;
const ROOT_POINTER_XSDT: usize = 24;
const HEADER_SIZE: usize = size_of::<SdtHeader>();
const HEADER_LENGTH: usize = 4;

const MADT_APIC_ADDRESS: usize = HEADER_SIZE;
const MADT_ENTRIES: usize = HEADER_SIZE + 8;
/// Every entry starts with its kind and its length, one byte each.
const ENTRY_HEADER_SIZE: usize = 2;
const ADDRESS_OVERRIDE: u8 = 5;
const ADDRESS_OVERRIDE_ADDRESS: usize = 4;
const ADDRESS_OVERRIDE_SIZE: usize = 12;

/// The end of the last field that [`find_pm_timer`] uses, without and with the 64-bit addresses
/// that revision 2 brought.
const FADT_SIZE: usize = 116;
const FADT_EXTENDED_REVISION: u8 = 2;
const FADT_EXTENDED_SIZE: usize = 220;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcpiTablesError {
    NoRootPointer,
    /// The root pointer or the table it leads to is damaged.
    InvalidRoot,
    /// Missing, or its checksum is wrong.
    NoMadt,
    InvalidMadt,
    /// No usable ACPI power management timer.
    NoReferenceClock,
}

impl fmt::Display for AcpiTablesError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NoRootPointer => "the firmware reported no ACPI root pointer",
            Self::InvalidRoot => "the ACPI root tables are invalid",
            Self::NoMadt => "there is no valid ACPI interrupt controller table (MADT)",
            Self::InvalidMadt => "the ACPI interrupt controller table (MADT) has a malformed entry",
            Self::NoReferenceClock => "there is no ACPI timer to use as a reference clock",
        })
    }
}

/// What the tables say about the hardware that the kernel needs for time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeHardware {
    pub local_apic_address: u64,
    pub pm_timer: PmTimerLocation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PmTimerLocation {
    pub port: u16,
    /// Otherwise it has 24 bits.
    pub is_32_bit: bool,
}

/// Reads physical memory, but only RAM.
#[derive(Clone, Copy)]
pub struct TableReader<'a> {
    regions: &'a [MemoryRegion],
    /// The address at which physical address zero is, or would be, mapped.
    direct_map_base: usize,
}

impl<'a> TableReader<'a> {
    /// # Safety
    /// The regions must have passed the checks of a memory map. All RAM in them must be readable
    /// at its physical address plus `direct_map_base`, and nothing may write to ACPI tables.
    pub const unsafe fn new(regions: &'a [MemoryRegion], direct_map_base: usize) -> Self {
        Self { regions, direct_map_base }
    }

    fn pointer(&self, physical: usize, byte_length: usize) -> Option<*const u8> {
        let start = physical as u64;
        let end = start.checked_add(byte_length as u64)?;
        is_all_memory(self.regions, &(start..end))
            .then(|| with_exposed_provenance(self.direct_map_base.wrapping_add(physical)))
    }

    fn read<const SIZE: usize>(&self, physical: usize) -> Option<[u8; SIZE]> {
        let pointer = self.pointer(physical, SIZE)?;
        // SAFETY: `pointer` checked that the whole range is RAM, which `new` requires to be
        // readable. Byte arrays have no alignment.
        Some(unsafe { pointer.cast::<[u8; SIZE]>().read() })
    }
}

/// Larger than every type that the crate maps.
const EMPTY_TABLE_SIZE: usize = 512;
static EMPTY_TABLE: [u8; EMPTY_TABLE_SIZE] = [0; EMPTY_TABLE_SIZE];

/// The crate only reads, so nothing needs to be unmapped.
impl AcpiHandler for TableReader<'_> {
    /// This can't fail, so an address outside RAM leads to a block of zeros, which the crate then
    /// rejects because the signature is wrong.
    unsafe fn map_physical_region<T>(
        &self,
        physical_address: usize,
        size: usize,
    ) -> PhysicalMapping<Self, T> {
        const { assert!(size_of::<T>() <= EMPTY_TABLE_SIZE && align_of::<T>() == 1) };
        let (pointer, size) = match self.pointer(physical_address, size) {
            Some(pointer) => (pointer, size),
            None => (EMPTY_TABLE.as_ptr(), size.min(EMPTY_TABLE_SIZE)),
        };
        let start = NonNull::new(pointer.cast_mut().cast::<T>())
            .expect("neither the direct map nor a static contains address zero");
        // SAFETY: `size` bytes at `start` are readable for good, and `T` needs no alignment.
        unsafe { PhysicalMapping::new(physical_address, start, size, size, *self) }
    }

    fn unmap_physical_region<T>(_region: &PhysicalMapping<Self, T>) {}
}

pub fn find_time_hardware(
    reader: TableReader,
    root_pointer: u64,
) -> Result<TimeHardware, AcpiTablesError> {
    let tables = open_tables(reader, root_pointer)?;
    let madt = tables.find_table::<Madt>().map_err(|_| AcpiTablesError::NoMadt)?;
    Ok(TimeHardware {
        local_apic_address: find_local_apic(table_bytes(&madt))?,
        pm_timer: find_pm_timer(&tables).ok_or(AcpiTablesError::NoReferenceClock)?,
    })
}

fn open_tables<'a>(
    reader: TableReader<'a>,
    root_pointer: u64,
) -> Result<AcpiTables<TableReader<'a>>, AcpiTablesError> {
    if root_pointer == 0 {
        return Err(AcpiTablesError::NoRootPointer);
    }
    check_root_lengths(&reader, root_pointer as usize).ok_or(AcpiTablesError::InvalidRoot)?;
    // SAFETY: `check_root_lengths` read a root pointer structure there.
    unsafe { AcpiTables::from_rsdp(reader, root_pointer as usize) }
        .map_err(|_| AcpiTablesError::InvalidRoot)
}

/// Checks the two lengths that the crate uses before it has checked them. `None` if one is wrong.
fn check_root_lengths(reader: &TableReader, root_pointer: usize) -> Option<()> {
    let root: [u8; ROOT_POINTER_SIZE] = reader.read(root_pointer)?;
    let table = if root[ROOT_POINTER_REVISION] == 0 {
        read_u32(&root, ROOT_POINTER_RSDT)? as usize
    } else {
        if read_u32(&root, ROOT_POINTER_LENGTH)? as usize != ROOT_POINTER_SIZE {
            return None;
        }
        read_u64(&root, ROOT_POINTER_XSDT)? as usize
    };
    let header: [u8; HEADER_SIZE] = reader.read(table)?;
    (read_u32(&header, HEADER_LENGTH)? as usize >= HEADER_SIZE).then_some(())
}

fn table_bytes<'a, T>(table: &'a PhysicalMapping<TableReader, T>) -> &'a [u8] {
    let start = table.virtual_start().as_ptr().cast::<u8>();
    // SAFETY: the mapping comes from `map_physical_region`, so this many bytes are readable, and
    // nothing writes to them.
    unsafe { core::slice::from_raw_parts(start, table.region_length()) }
}

/// Walks all entries, because one of them can replace the address in the table's fixed part.
fn find_local_apic(madt: &[u8]) -> Result<u64, AcpiTablesError> {
    const INVALID: AcpiTablesError = AcpiTablesError::InvalidMadt;
    let mut address = u64::from(read_u32(madt, MADT_APIC_ADDRESS).ok_or(INVALID)?);
    for entry in madt_entries(madt)? {
        let entry = entry?;
        if entry[0] == ADDRESS_OVERRIDE {
            if entry.len() != ADDRESS_OVERRIDE_SIZE {
                return Err(INVALID);
            }
            address = read_u64(entry, ADDRESS_OVERRIDE_ADDRESS).ok_or(INVALID)?;
        }
    }
    Ok(address)
}

/// The variable part of the table, entry by entry with its header. Ends after the first malformed
/// one.
fn madt_entries(
    madt: &[u8],
) -> Result<impl Iterator<Item = Result<&[u8], AcpiTablesError>>, AcpiTablesError> {
    const INVALID: AcpiTablesError = AcpiTablesError::InvalidMadt;
    let mut rest = madt.get(MADT_ENTRIES..).ok_or(INVALID)?;
    Ok(core::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let length = rest.get(1).map_or(0, |length| usize::from(*length));
        let split = rest.split_at_checked(length).filter(|_| length >= ENTRY_HEADER_SIZE);
        let (entry, following) =
            split.map_or((Err(INVALID), &rest[..0]), |(entry, following)| (Ok(entry), following));
        rest = following;
        Some(entry)
    }))
}

fn find_pm_timer(tables: &AcpiTables<TableReader>) -> Option<PmTimerLocation> {
    let fadt = tables.find_table::<Fadt>().ok()?;
    let has_extension = fadt.header().revision >= FADT_EXTENDED_REVISION;
    let required = if has_extension { FADT_EXTENDED_SIZE } else { FADT_SIZE };
    if fadt.region_length() < required {
        return None;
    }
    let block = fadt.pm_timer_block().ok()??;
    if block.address_space != AddressSpace::SystemIo {
        return None;
    }
    let flags = fadt.flags;
    Some(PmTimerLocation {
        port: u16::try_from(block.address).ok()?,
        is_32_bit: flags.pm_timer_is_32_bit(),
    })
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    bytes.get(offset..)?.first_chunk().map(|chunk| u16::from_le_bytes(*chunk))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    bytes.get(offset..)?.first_chunk().map(|chunk| u32::from_le_bytes(*chunk))
}

fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    bytes.get(offset..)?.first_chunk().map(|chunk| u64::from_le_bytes(*chunk))
}

#[cfg(test)]
mod tests;
