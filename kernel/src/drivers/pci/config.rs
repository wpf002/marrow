//! PCI configuration space.

use core::fmt;

/// Bytes of configuration space that a PCI Express function has.
pub const SPACE_SIZE: u16 = 4096;
/// The part that every function has. Capabilities outside it are of another kind.
pub const COMPATIBLE_SPACE_SIZE: u16 = 256;

pub const VENDOR_ID: u16 = 0x00;
pub const COMMAND: u16 = 0x04;
pub const STATUS: u16 = 0x06;
pub const REVISION_AND_CLASS: u16 = 0x08;
pub const HEADER_TYPE: u16 = 0x0e;
pub const FIRST_BAR: u16 = 0x10;
/// Only in bridges.
pub const SECONDARY_BUS: u16 = 0x19;
pub const FIRST_CAPABILITY: u16 = 0x34;

pub const COMMAND_IO: u16 = 1 << 0;
pub const COMMAND_MEMORY: u16 = 1 << 1;
pub const COMMAND_BUS_MASTER: u16 = 1 << 2;
pub const COMMAND_INTERRUPT_DISABLE: u16 = 1 << 10;

pub const DEVICES_PER_BUS: u8 = 32;
pub const FUNCTIONS_PER_DEVICE: u8 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FunctionAddress {
    pub segment: u16,
    pub bus: u8,
    /// Below [`DEVICES_PER_BUS`].
    pub device: u8,
    /// Below [`FUNCTIONS_PER_DEVICE`].
    pub function: u8,
}

impl fmt::Display for FunctionAddress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { segment, bus, device, function } = self;
        write!(formatter, "{segment:04x}:{bus:02x}:{device:02x}.{function}")
    }
}

/// Offsets must be a multiple of the size of the access. A function that doesn't exist reads as all
/// ones and ignores writes.
pub trait ConfigSpace: Send + Sync {
    /// Makes a bus accessible. Returns false if the machine has no such bus, or no memory is left to
    /// map it. The functions of a bus that isn't open don't exist.
    fn open_bus(&self, segment: u16, bus: u8) -> bool;

    fn read_u32(&self, function: FunctionAddress, offset: u16) -> u32;
    fn write_u32(&self, function: FunctionAddress, offset: u16, value: u32);
    /// Registers next to each other can react to a write of the bits that were read, so there must
    /// be a way to write only two bytes.
    fn write_u16(&self, function: FunctionAddress, offset: u16, value: u16);

    fn read_u16(&self, function: FunctionAddress, offset: u16) -> u16 {
        (self.read_u32(function, offset & !3) >> (8 * (offset & 2))) as u16
    }

    fn read_u8(&self, function: FunctionAddress, offset: u16) -> u8 {
        (self.read_u32(function, offset & !3) >> (8 * (offset & 3))) as u8
    }
}

#[cfg(target_os = "none")]
pub use mapped::MappedConfigSpace;

#[cfg(target_os = "none")]
mod mapped {
    use super::{ConfigSpace, DEVICES_PER_BUS, FUNCTIONS_PER_DEVICE, FunctionAddress, SPACE_SIZE};
    use crate::acpi_tables::PciSegment;
    use crate::memory;
    use crate::sync::SpinLock;
    use alloc::vec::Vec;
    use core::arch::asm;
    use core::ptr::with_exposed_provenance_mut;

    const BYTES_PER_BUS: u64 =
        SPACE_SIZE as u64 * DEVICES_PER_BUS as u64 * FUNCTIONS_PER_DEVICE as u64;

    /// Configuration space in memory, mapped bus by bus as it is needed.
    pub struct MappedConfigSpace {
        segments: Vec<PciSegment>,
        open_buses: SpinLock<Vec<OpenBus>>,
    }

    struct OpenBus {
        segment: u16,
        bus: u8,
        address: u64,
    }

    impl MappedConfigSpace {
        /// # Safety
        /// The segments must come from the firmware's tables, and nothing else may access
        /// configuration space.
        pub unsafe fn new(segments: Vec<PciSegment>) -> Self {
            Self { segments, open_buses: SpinLock::new(Vec::new()) }
        }

        fn find_bus(&self, segment: u16, bus: u8) -> Option<u64> {
            let open_buses = self.open_buses.lock();
            let open = open_buses.iter().find(|open| open.segment == segment && open.bus == bus);
            open.map(|open| open.address)
        }

        fn register<T>(&self, function: FunctionAddress, offset: u16) -> Option<*mut T> {
            assert!(function.device < DEVICES_PER_BUS && function.function < FUNCTIONS_PER_DEVICE);
            assert!(offset < SPACE_SIZE && usize::from(offset).is_multiple_of(size_of::<T>()));
            let bus = self.find_bus(function.segment, function.bus)?;
            let function = u64::from(function.device) * u64::from(FUNCTIONS_PER_DEVICE)
                + u64::from(function.function);
            let address = bus + function * u64::from(SPACE_SIZE) + u64::from(offset);
            Some(with_exposed_provenance_mut(address as usize))
        }
    }

    /// Some AMD CPUs reach configuration space in memory only through moves from and to `eax`, so
    /// the accesses can't be left to the compiler.
    impl ConfigSpace for MappedConfigSpace {
        fn open_bus(&self, segment: u16, bus: u8) -> bool {
            if self.find_bus(segment, bus).is_some() {
                return true;
            }
            let mut segments = self.segments.iter();
            let location =
                segments.find(|entry| entry.number == segment && entry.buses.contains(&bus));
            let physical = location.and_then(|location| {
                location.base_address.checked_add(u64::from(bus) * BYTES_PER_BUS)
            });
            let address =
                physical.and_then(|physical| memory::map_device(physical, BYTES_PER_BUS).ok());
            if let Some(address) = address {
                self.open_buses.lock().push(OpenBus { segment, bus, address });
            }
            address.is_some()
        }

        fn read_u32(&self, function: FunctionAddress, offset: u16) -> u32 {
            let Some(register) = self.register::<u32>(function, offset) else { return u32::MAX };
            let value: u32;
            // SAFETY: `register` returns the address of an aligned register in a mapped bus, and
            // reading configuration space has no side effect.
            unsafe {
                asm!("mov eax, [{}]", in(reg) register, out("eax") value,
                    options(nostack, preserves_flags, readonly));
            }
            value
        }

        fn write_u32(&self, function: FunctionAddress, offset: u16, value: u32) {
            if let Some(register) = self.register::<u32>(function, offset) {
                // SAFETY: as for reading. `PciDevice` vouches for the effects on the device.
                unsafe {
                    asm!("mov [{}], eax", in(reg) register, in("eax") value,
                        options(nostack, preserves_flags));
                }
            }
        }

        fn write_u16(&self, function: FunctionAddress, offset: u16, value: u16) {
            if let Some(register) = self.register::<u16>(function, offset) {
                // SAFETY: as for `write_u32`.
                unsafe {
                    asm!("mov [{}], ax", in(reg) register, in("ax") value,
                        options(nostack, preserves_flags));
                }
            }
        }
    }
}

/// A machine for unit tests: buses with functions whose registers read back what was written,
/// within the bits that are writable.
#[cfg(test)]
pub mod fake {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct FakeConfigSpace {
        functions: Mutex<BTreeMap<FunctionAddress, FakeFunction>>,
        pub closed_buses: BTreeSet<u8>,
    }

    pub struct FakeFunction {
        pub bytes: Vec<u8>,
        writable: Vec<u8>,
    }

    impl FakeFunction {
        /// Has a header without BARs and capabilities.
        pub fn new(vendor: u16, device: u16, class: [u8; 3], header_type: u8) -> Self {
            let mut function = Self { bytes: vec![0; 4096], writable: vec![0; 4096] };
            function.put(VENDOR_ID, &vendor.to_le_bytes());
            function.put(VENDOR_ID + 2, &device.to_le_bytes());
            function.put(REVISION_AND_CLASS + 1, &[class[2], class[1], class[0]]);
            function.put(HEADER_TYPE, &[header_type]);
            function.allow(COMMAND, &[0xff, 0xff]);
            function
        }

        pub fn put(&mut self, offset: u16, bytes: &[u8]) {
            self.bytes[usize::from(offset)..][..bytes.len()].copy_from_slice(bytes);
        }

        /// Lets writes change the bits that are set in `mask`.
        pub fn allow(&mut self, offset: u16, mask: &[u8]) {
            self.writable[usize::from(offset)..][..mask.len()].copy_from_slice(mask);
        }

        fn write(&mut self, offset: u16, bytes: &[u8]) {
            for (index, byte) in (usize::from(offset)..).zip(bytes) {
                let mask = self.writable[index];
                self.bytes[index] = self.bytes[index] & !mask | byte & mask;
            }
        }
    }

    pub fn at(bus: u8, device: u8, function: u8) -> FunctionAddress {
        FunctionAddress { segment: 0, bus, device, function }
    }

    impl FakeConfigSpace {
        pub fn add(&self, address: FunctionAddress, function: FakeFunction) {
            self.functions.lock().unwrap().insert(address, function);
        }
    }

    impl ConfigSpace for FakeConfigSpace {
        fn open_bus(&self, _segment: u16, bus: u8) -> bool {
            !self.closed_buses.contains(&bus)
        }

        fn read_u32(&self, function: FunctionAddress, offset: u16) -> u32 {
            assert!(offset.is_multiple_of(4), "{offset:#x}");
            let functions = self.functions.lock().unwrap();
            functions.get(&function).map_or(u32::MAX, |function| {
                let bytes = &function.bytes[usize::from(offset)..][..4];
                u32::from_le_bytes(bytes.try_into().unwrap())
            })
        }

        fn write_u32(&self, function: FunctionAddress, offset: u16, value: u32) {
            assert!(offset.is_multiple_of(4), "{offset:#x}");
            if let Some(function) = self.functions.lock().unwrap().get_mut(&function) {
                function.write(offset, &value.to_le_bytes());
            }
        }

        fn write_u16(&self, function: FunctionAddress, offset: u16, value: u16) {
            assert!(offset.is_multiple_of(2), "{offset:#x}");
            if let Some(function) = self.functions.lock().unwrap().get_mut(&function) {
                function.write(offset, &value.to_le_bytes());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{FakeConfigSpace, FakeFunction, at};
    use super::*;

    #[test]
    fn small_registers_are_cut_out_of_large_ones() {
        let space = FakeConfigSpace::default();
        space.add(at(0, 1, 2), FakeFunction::new(0x8086, 0x10d3, [2, 0, 0], 0x80));
        assert_eq!(space.read_u16(at(0, 1, 2), VENDOR_ID), 0x8086);
        assert_eq!(space.read_u16(at(0, 1, 2), VENDOR_ID + 2), 0x10d3);
        assert_eq!(space.read_u8(at(0, 1, 2), REVISION_AND_CLASS + 3), 2);
        assert_eq!(space.read_u8(at(0, 1, 2), HEADER_TYPE), 0x80);
        assert_eq!(space.read_u16(at(0, 1, 3), VENDOR_ID), 0xffff);
        assert_eq!(at(0, 31, 2).to_string(), "0000:00:1f.2");
    }
}
