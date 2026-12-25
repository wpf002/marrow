//! Interrupts that arrive at an I/O APIC.

use crate::acpi_tables::IoApicLocation;
use crate::arch::apic;
use crate::arch::io_apic::{self, IoApic, NoSuchInput, Polarity};
use crate::interrupts::InterruptLine;
use crate::memory::{self, MemoryError};
use crate::sync::SpinLock;
use crate::warning;
use alloc::vec::Vec;
use core::ptr::with_exposed_provenance_mut;

static IO_APICS: SpinLock<Vec<IoApic<MappedIoApic>>> = SpinLock::new(Vec::new());

pub fn attach_io_apics(locations: &[IoApicLocation]) {
    for location in locations {
        match map_io_apic(location) {
            Ok(io_apic) => IO_APICS.lock().push(io_apic),
            Err(error) => warning!("I/O APIC at {:#x}: {error}", location.address),
        }
    }
}

fn map_io_apic(location: &IoApicLocation) -> Result<IoApic<MappedIoApic>, MemoryError> {
    let registers = memory::map_device(location.address, io_apic::REGISTERS_SIZE)?;
    Ok(IoApic::new(MappedIoApic(registers), location.first_input))
}

struct MappedIoApic(u64);

impl io_apic::Registers for MappedIoApic {
    fn read(&self, offset: usize) -> u32 {
        let register = with_exposed_provenance_mut::<u32>(self.0 as usize + offset);
        // SAFETY: `map_io_apic` mapped the registers, and `IoApic` uses only the two offsets that
        // exist.
        unsafe { register.read_volatile() }
    }

    fn write(&self, offset: usize, value: u32) {
        let register = with_exposed_provenance_mut::<u32>(self.0 as usize + offset);
        // SAFETY: as for `read`. An I/O APIC doesn't access memory.
        unsafe { register.write_volatile(value) }
    }
}

/// Makes the edges of a legacy interrupt arrive at `line`.
pub fn route_legacy_interrupt(
    input: u32,
    polarity: Polarity,
    line: &InterruptLine,
) -> Result<(), NoSuchInput> {
    let destination = apic::current().ok_or(NoSuchInput(input))?.id();
    let io_apics = IO_APICS.lock();
    io_apics
        .iter()
        .any(|io_apic| io_apic.route_edge(input, polarity, line.vector(), destination))
        .then_some(())
        .ok_or(NoSuchInput(input))
}
