//! Finds PCI configuration space, the I/O APICs and the wiring of the interrupts of old devices.

use super::{
    AcpiTablesError, HEADER_SIZE, TableReader, madt_entries, open_tables, read_u16, read_u32,
    read_u64, table_bytes,
};
use crate::arch::io_apic::Polarity;
use acpi::madt::Madt;
use acpi::mcfg::Mcfg;
use alloc::vec::Vec;
use core::ops::RangeInclusive;

const IO_APIC: u8 = 1;
const IO_APIC_ADDRESS: usize = 4;
const IO_APIC_FIRST_INPUT: usize = 8;
const IO_APIC_SIZE: usize = 12;

const SOURCE_OVERRIDE: u8 = 2;
const SOURCE_OVERRIDE_IRQ: usize = 3;
const SOURCE_OVERRIDE_INPUT: usize = 4;
const SOURCE_OVERRIDE_FLAGS: usize = 8;
const SOURCE_OVERRIDE_SIZE: usize = 10;
/// In the flags, two bits each. Zero means what is usual for the bus, which is active high and
/// edge-triggered for ISA.
const POLARITY_MASK: u16 = 0b11;
const POLARITY_LOW: u16 = 0b11;
const TRIGGER_MASK: u16 = 0b11 << 2;
const TRIGGER_LEVEL: u16 = 0b11 << 2;

const KEYBOARD_IRQ: u8 = 1;
/// Of the second port of the PS/2 controller.
const MOUSE_IRQ: u8 = 12;
/// Of the first serial port.
const SERIAL_IRQ: u8 = 4;

const MCFG_ENTRIES: usize = HEADER_SIZE + 8;
const MCFG_ENTRY_SIZE: usize = 16;
const MCFG_ENTRY_SEGMENT: usize = 8;
const MCFG_ENTRY_FIRST_BUS: usize = 10;
const MCFG_ENTRY_LAST_BUS: usize = 11;

/// What the tables say about how devices are reached. Parts that are missing are left out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceHardware {
    pub pci_segments: Vec<PciSegment>,
    pub io_apics: Vec<IoApicLocation>,
    pub keyboard_interrupt: LegacyInterrupt,
    pub mouse_interrupt: LegacyInterrupt,
    pub serial_interrupt: LegacyInterrupt,
}

/// Memory through which the configuration space of a range of buses is accessed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PciSegment {
    /// The physical address for bus 0, even if the range starts at another one.
    pub base_address: u64,
    pub number: u16,
    pub buses: RangeInclusive<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoApicLocation {
    pub address: u64,
    pub first_input: u32,
}

/// How an interrupt of an ISA device reaches the I/O APICs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LegacyInterrupt {
    pub input: u32,
    pub polarity: Polarity,
    pub is_level_triggered: bool,
}

/// Fails only if the tables as a whole can't be read.
pub fn find_device_hardware(
    reader: TableReader,
    root_pointer: u64,
) -> Result<DeviceHardware, AcpiTablesError> {
    let tables = open_tables(reader, root_pointer)?;
    let madt = tables.find_table::<Madt>().map_err(|_| AcpiTablesError::NoMadt)?;
    let mcfg = tables.find_table::<Mcfg>();
    Ok(DeviceHardware {
        pci_segments: mcfg.map_or(Vec::new(), |mcfg| read_segments(table_bytes(&mcfg))),
        io_apics: find_io_apics(table_bytes(&madt))?,
        keyboard_interrupt: find_legacy_interrupt(table_bytes(&madt), KEYBOARD_IRQ)?,
        mouse_interrupt: find_legacy_interrupt(table_bytes(&madt), MOUSE_IRQ)?,
        serial_interrupt: find_legacy_interrupt(table_bytes(&madt), SERIAL_IRQ)?,
    })
}

fn read_segments(mcfg: &[u8]) -> Vec<PciSegment> {
    let entries = mcfg.get(MCFG_ENTRIES..).unwrap_or_default().chunks_exact(MCFG_ENTRY_SIZE);
    entries
        .filter_map(|entry| {
            let buses = entry[MCFG_ENTRY_FIRST_BUS]..=entry[MCFG_ENTRY_LAST_BUS];
            let base_address = read_u64(entry, 0)?;
            let number = read_u16(entry, MCFG_ENTRY_SEGMENT)?;
            (base_address != 0 && !buses.is_empty()).then_some(PciSegment {
                base_address,
                number,
                buses,
            })
        })
        .collect()
}

fn find_io_apics(madt: &[u8]) -> Result<Vec<IoApicLocation>, AcpiTablesError> {
    let mut io_apics = Vec::new();
    for entry in madt_entries(madt)? {
        let entry = entry?;
        if entry[0] == IO_APIC {
            let entry = entry.get(..IO_APIC_SIZE).ok_or(AcpiTablesError::InvalidMadt)?;
            io_apics.push(IoApicLocation {
                address: read_u32(entry, IO_APIC_ADDRESS).unwrap_or_default().into(),
                first_input: read_u32(entry, IO_APIC_FIRST_INPUT).unwrap_or_default(),
            });
        }
    }
    Ok(io_apics)
}

fn find_legacy_interrupt(madt: &[u8], irq: u8) -> Result<LegacyInterrupt, AcpiTablesError> {
    let mut interrupt = LegacyInterrupt {
        input: irq.into(),
        polarity: Polarity::ActiveHigh,
        is_level_triggered: false,
    };
    for entry in madt_entries(madt)? {
        let entry = entry?;
        if entry[0] != SOURCE_OVERRIDE {
            continue;
        }
        let entry = entry.get(..SOURCE_OVERRIDE_SIZE).ok_or(AcpiTablesError::InvalidMadt)?;
        if entry[SOURCE_OVERRIDE_IRQ] == irq {
            let flags = read_u16(entry, SOURCE_OVERRIDE_FLAGS).unwrap_or_default();
            interrupt = LegacyInterrupt {
                input: read_u32(entry, SOURCE_OVERRIDE_INPUT).unwrap_or_default(),
                polarity: if flags & POLARITY_MASK == POLARITY_LOW {
                    Polarity::ActiveLow
                } else {
                    Polarity::ActiveHigh
                },
                is_level_triggered: flags & TRIGGER_MASK == TRIGGER_LEVEL,
            };
        }
    }
    Ok(interrupt)
}

#[cfg(test)]
mod tests {
    use super::super::MADT_ENTRIES;
    use super::*;

    const KEYBOARD_DEFAULT: LegacyInterrupt =
        LegacyInterrupt { input: 1, polarity: Polarity::ActiveHigh, is_level_triggered: false };

    fn madt(entries: &[&[u8]]) -> Vec<u8> {
        let mut madt = vec![0; MADT_ENTRIES];
        madt.extend(entries.concat());
        madt
    }

    fn mcfg(entries: &[(u64, u16, u8, u8)]) -> Vec<u8> {
        let mut mcfg = vec![0; MCFG_ENTRIES];
        for (base, segment, first, last) in entries {
            mcfg.extend(base.to_le_bytes());
            mcfg.extend(segment.to_le_bytes());
            mcfg.extend([*first, *last, 0, 0, 0, 0]);
        }
        mcfg
    }

    #[test]
    fn every_usable_segment_is_listed() {
        let table = mcfg(&[(0xb000_0000, 0, 0, 0xff), (0, 1, 0, 1), (0x1000, 2, 5, 4)]);
        let expected = PciSegment { base_address: 0xb000_0000, number: 0, buses: 0..=0xff };
        assert_eq!(read_segments(&table), [expected]);
        assert_eq!(read_segments(&table[..MCFG_ENTRIES + 15]), []);
        assert_eq!(read_segments(&[]), []);
    }

    #[test]
    fn io_apics_are_found_between_other_entries() {
        let first = [1, 12, 0, 0, 0, 0, 0xc0, 0xfe, 0, 0, 0, 0];
        let second = [1, 12, 1, 0, 0, 0x10, 0xc0, 0xfe, 24, 0, 0, 0];
        let table = madt(&[&[0, 8, 0, 0, 1, 0, 0, 0], &first, &second]);
        assert_eq!(
            find_io_apics(&table),
            Ok(vec![
                IoApicLocation { address: 0xfec0_0000, first_input: 0 },
                IoApicLocation { address: 0xfec0_1000, first_input: 24 },
            ])
        );
        let short = madt(&[&[1, 6, 0, 0, 0, 0]]);
        assert_eq!(find_io_apics(&short), Err(AcpiTablesError::InvalidMadt));
    }

    #[test]
    fn an_override_changes_the_keyboard_interrupt() {
        let find_keyboard_interrupt = |madt: &[u8]| find_legacy_interrupt(madt, KEYBOARD_IRQ);
        let timer = [2, 10, 0, 0, 2, 0, 0, 0, 0x0f, 0];
        assert_eq!(find_keyboard_interrupt(&madt(&[&timer])), Ok(KEYBOARD_DEFAULT));
        let usual = [2, 10, 0, 1, 1, 0, 0, 0, 0, 0];
        assert_eq!(find_keyboard_interrupt(&madt(&[&usual])), Ok(KEYBOARD_DEFAULT));
        let low_edge = [2, 10, 0, 1, 9, 0, 0, 0, 0b0111, 0];
        let expected =
            LegacyInterrupt { input: 9, polarity: Polarity::ActiveLow, is_level_triggered: false };
        assert_eq!(find_keyboard_interrupt(&madt(&[&low_edge, &timer])), Ok(expected));
        let serial = LegacyInterrupt { input: 4, ..KEYBOARD_DEFAULT };
        assert_eq!(find_legacy_interrupt(&madt(&[&low_edge]), SERIAL_IRQ), Ok(serial));
        let level = [2, 10, 0, 1, 1, 0, 0, 0, 0b1101, 0];
        let expected = LegacyInterrupt { is_level_triggered: true, ..KEYBOARD_DEFAULT };
        assert_eq!(find_keyboard_interrupt(&madt(&[&level])), Ok(expected));
        let short = madt(&[&[2, 4, 0, 1]]);
        assert_eq!(find_keyboard_interrupt(&short), Err(AcpiTablesError::InvalidMadt));
    }
}
