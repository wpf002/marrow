use super::*;
use bootinfo::RegionKind::{AcpiReclaimable, Reserved};
use bootinfo::layout::PAGE_SIZE;

/// Physical addresses of the tables, all in one page of RAM.
const PAGE: usize = 0x7000;
const ROOT_POINTER: usize = PAGE;
const ROOT_TABLE: usize = PAGE + 0x100;
const MADT: usize = PAGE + 0x200;
const FADT: usize = PAGE + 0x400;
/// An address in a page of device memory.
const NOT_RAM: usize = PAGE + PAGE_SIZE as usize;

const APIC_ADDRESS: u32 = 0xfee0_0000;
const PM_TIMER_PORT: u32 = 0x608;
const LOCAL_APIC_ENTRY: [u8; 8] = [0, 8, 0, 0, 1, 0, 0, 0];

const FADT_PM_TIMER: usize = 76;
const FADT_PM_TIMER_LENGTH: usize = 91;
const FADT_FLAGS: usize = 112;
const FADT_EXTENDED_PM_TIMER: usize = 208;
const PM_TIMER_32_BIT: u32 = 1 << 8;

/// Contents of the page of RAM, with a root pointer of the given revision.
struct Tables {
    bytes: Vec<u8>,
}

impl Tables {
    fn new(root_revision: u8) -> Self {
        let mut tables = Self { bytes: vec![0; PAGE_SIZE as usize] };
        let (signature, addresses) = if root_revision == 0 {
            (b"RSDT", [MADT, FADT].map(|address| (address as u32).to_le_bytes()).concat())
        } else {
            (b"XSDT", [MADT, FADT].map(|address| (address as u64).to_le_bytes()).concat())
        };
        tables.put(ROOT_TABLE, &table(signature, 1, &addresses));
        tables.put_root_pointer(root_revision, ROOT_TABLE, ROOT_POINTER_SIZE as u32);
        tables.put(MADT, &madt(&LOCAL_APIC_ENTRY));
        tables.put(FADT, &fadt(3, 244, PM_TIMER_PORT, 0));
        tables
    }

    fn put(&mut self, physical: usize, bytes: &[u8]) {
        self.bytes[physical - PAGE..][..bytes.len()].copy_from_slice(bytes);
    }

    fn put_root_pointer(&mut self, revision: u8, root_table: usize, length: u32) {
        let mut root = Vec::from(b"RSD PTR \0MARROW");
        root.push(revision);
        root.extend(if revision == 0 { root_table as u32 } else { 0 }.to_le_bytes());
        root[8] = checksum(&root);
        root.extend(length.to_le_bytes());
        root.extend((root_table as u64).to_le_bytes());
        root.extend([0; 4]);
        root[32] = checksum(&root);
        self.put(ROOT_POINTER, &root);
    }

    fn find_from(&self, root_pointer: usize) -> Result<TimeHardware, AcpiTablesError> {
        let regions = [
            MemoryRegion::new(PAGE as u64, 1, AcpiReclaimable),
            MemoryRegion::new(NOT_RAM as u64, 1, Reserved),
        ];
        let base = self.bytes.as_ptr().expose_provenance().wrapping_sub(PAGE);
        // SAFETY: the only RAM in the regions is the page in `bytes`, which nothing writes to.
        let reader = unsafe { TableReader::new(&regions, base) };
        find_time_hardware(reader, root_pointer as u64)
    }

    fn find(&self) -> Result<TimeHardware, AcpiTablesError> {
        self.find_from(ROOT_POINTER)
    }
}

/// What has to be added so that all bytes sum up to zero.
fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0_u8, |sum, &byte| sum.wrapping_sub(byte))
}

fn with_checksum(mut table: Vec<u8>) -> Vec<u8> {
    table[9] = 0;
    table[9] = checksum(&table);
    table
}

fn table(signature: &[u8; 4], revision: u8, body: &[u8]) -> Vec<u8> {
    let mut table = signature.to_vec();
    table.extend(((HEADER_SIZE + body.len()) as u32).to_le_bytes());
    table.extend([revision, 0]);
    table.extend(b"MARROWTESTDATA");
    table.resize(HEADER_SIZE, 0);
    table.extend(body);
    with_checksum(table)
}

fn madt(entries: &[u8]) -> Vec<u8> {
    table(b"APIC", 3, &[&APIC_ADDRESS.to_le_bytes(), &[0; 4], entries].concat())
}

fn fadt(revision: u8, length: usize, port: u32, flags: u32) -> Vec<u8> {
    let mut fadt = table(b"FACP", revision, &[0; 244 - HEADER_SIZE]);
    fadt[FADT_PM_TIMER..][..4].copy_from_slice(&port.to_le_bytes());
    fadt[FADT_PM_TIMER_LENGTH] = 4;
    fadt[FADT_FLAGS..][..4].copy_from_slice(&flags.to_le_bytes());
    fadt[HEADER_LENGTH..][..4].copy_from_slice(&(length as u32).to_le_bytes());
    fadt.truncate(length);
    with_checksum(fadt)
}

fn error_with_madt(madt: &[u8]) -> AcpiTablesError {
    let mut tables = Tables::new(2);
    tables.put(MADT, madt);
    tables.find().unwrap_err()
}

fn pm_timer_with_fadt(fadt: &[u8]) -> Result<PmTimerLocation, AcpiTablesError> {
    let mut tables = Tables::new(2);
    tables.put(FADT, fadt);
    tables.find().map(|hardware| hardware.pm_timer)
}

#[test]
fn both_kinds_of_root_table_lead_to_the_hardware() {
    let expected = TimeHardware {
        local_apic_address: APIC_ADDRESS.into(),
        pm_timer: PmTimerLocation { port: 0x608, is_32_bit: false },
    };
    assert_eq!(Tables::new(0).find(), Ok(expected));
    assert_eq!(Tables::new(2).find(), Ok(expected));
}

#[test]
fn an_override_replaces_the_local_apic_address() {
    let mut entries = LOCAL_APIC_ENTRY.to_vec();
    entries.extend([ADDRESS_OVERRIDE, 12, 0, 0]);
    entries.extend(0x12_3456_7000_u64.to_le_bytes());
    let mut tables = Tables::new(2);
    tables.put(MADT, &madt(&entries));
    assert_eq!(tables.find().unwrap().local_apic_address, 0x12_3456_7000);
}

#[test]
fn a_bad_root_is_an_error() {
    let mut tables = Tables::new(2);
    assert_eq!(tables.find_from(0), Err(AcpiTablesError::NoRootPointer));
    let end_of_ram = NOT_RAM - ROOT_POINTER_SIZE + 1;
    for address in [NOT_RAM, end_of_ram, 0x1000, usize::MAX, ROOT_TABLE] {
        assert_eq!(tables.find_from(address), Err(AcpiTablesError::InvalidRoot), "{address:#x}");
    }
    for (root_table, length) in [(NOT_RAM, 36), (0, 36), (ROOT_TABLE, 0), (ROOT_TABLE, u32::MAX)] {
        tables.put_root_pointer(2, root_table, length);
        assert_eq!(tables.find(), Err(AcpiTablesError::InvalidRoot), "{root_table:#x} {length}");
    }
    let mut tables = Tables::new(2);
    tables.bytes[ROOT_POINTER_XSDT] ^= 1;
    assert_eq!(tables.find(), Err(AcpiTablesError::InvalidRoot));
}

#[test]
fn a_root_table_with_a_bad_length_is_an_error() {
    for length in [0, HEADER_SIZE as u32 - 1, PAGE_SIZE as u32, u32::MAX] {
        let mut tables = Tables::new(2);
        let mut root_table = table(b"XSDT", 1, &[]);
        root_table[HEADER_LENGTH..][..4].copy_from_slice(&length.to_le_bytes());
        tables.put(ROOT_TABLE, &with_checksum(root_table));
        assert_eq!(tables.find(), Err(AcpiTablesError::InvalidRoot), "{length}");
    }
}

#[test]
fn a_missing_or_damaged_madt_is_an_error() {
    let mut damaged = madt(&LOCAL_APIC_ENTRY);
    damaged[MADT_APIC_ADDRESS] ^= 1;
    assert_eq!(error_with_madt(&damaged), AcpiTablesError::NoMadt);
    assert_eq!(error_with_madt(b"NONE"), AcpiTablesError::NoMadt);

    let mut tables = Tables::new(2);
    let addresses = [NOT_RAM, usize::MAX, FADT].map(|address| (address as u64).to_le_bytes());
    tables.put(ROOT_TABLE, &table(b"XSDT", 1, &addresses.concat()));
    assert_eq!(tables.find(), Err(AcpiTablesError::NoMadt));
}

#[test]
fn malformed_madt_entries_are_an_error() {
    let malformed: [&[u8]; 6] = [
        &[0, 0],
        &[0, 1],
        &[0],
        &[0, 8, 0, 0],
        &[ADDRESS_OVERRIDE, 4, 0, 0],
        &[ADDRESS_OVERRIDE, 12, 0, 0, 0, 0, 0, 0],
    ];
    for entry in malformed {
        let entries = [&LOCAL_APIC_ENTRY, entry].concat();
        assert_eq!(error_with_madt(&madt(&entries)), AcpiTablesError::InvalidMadt, "{entry:?}");
    }
    // Shorter than its fixed part.
    assert_eq!(error_with_madt(&table(b"APIC", 3, &[])), AcpiTablesError::InvalidMadt);
    assert_eq!(error_with_madt(&table(b"APIC", 3, &[0; 7])), AcpiTablesError::InvalidMadt);
}

#[test]
fn a_madt_shorter_than_a_header_is_an_error() {
    // A length of zero passes the crate's checksum.
    for length in [0_u32, 20] {
        let mut madt = madt(&LOCAL_APIC_ENTRY);
        madt[HEADER_LENGTH..][..4].copy_from_slice(&length.to_le_bytes());
        madt[9] = 0;
        madt[9] = checksum(&madt[..length as usize]);
        assert_eq!(error_with_madt(&madt), AcpiTablesError::InvalidMadt, "{length}");
    }
}

#[test]
fn the_reference_clock_comes_from_the_old_or_the_extended_field() {
    let old = fadt(1, FADT_SIZE, PM_TIMER_PORT, PM_TIMER_32_BIT);
    assert_eq!(pm_timer_with_fadt(&old), Ok(PmTimerLocation { port: 0x608, is_32_bit: true }));

    let mut extended = fadt(3, 244, PM_TIMER_PORT, 0);
    extended[FADT_EXTENDED_PM_TIMER..][..4].copy_from_slice(&[1, 32, 0, 3]);
    extended[FADT_EXTENDED_PM_TIMER + 4..][..8].copy_from_slice(&0xb008_u64.to_le_bytes());
    let expected = PmTimerLocation { port: 0xb008, is_32_bit: false };
    assert_eq!(pm_timer_with_fadt(&with_checksum(extended.clone())), Ok(expected));

    let in_memory = 0;
    extended[FADT_EXTENDED_PM_TIMER] = in_memory;
    let no_clock = Err(AcpiTablesError::NoReferenceClock);
    assert_eq!(pm_timer_with_fadt(&with_checksum(extended)), no_clock);
}

#[test]
fn a_missing_reference_clock_is_an_error() {
    let mut damaged = fadt(3, 244, PM_TIMER_PORT, 0);
    damaged[FADT_PM_TIMER] ^= 1;
    let unusable = [
        damaged,
        fadt(3, 244, 0, 0),
        fadt(3, 244, 0x1_0000, 0),
        // Too short for their revision.
        fadt(1, FADT_SIZE - 1, PM_TIMER_PORT, 0),
        fadt(3, FADT_EXTENDED_SIZE - 1, PM_TIMER_PORT, 0),
    ];
    for fadt in unusable {
        assert_eq!(pm_timer_with_fadt(&fadt), Err(AcpiTablesError::NoReferenceClock));
    }
}
