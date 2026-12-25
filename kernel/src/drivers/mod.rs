//! Devices: finding them, and what their drivers offer to the rest of the kernel.
//!
//! A device that is missing or fails is reported and left out. Nothing here stops the boot, and no
//! wait for hardware is without a limit. What a device says, such as an index or a length, is
//! checked before it is used. There is no IOMMU, so a device that writes to memory it wasn't given
//! can't be stopped.
//!
//! What doesn't touch hardware also builds on the host, where it is unit tested.

pub mod ahci;
pub mod block;
pub mod disk;
pub mod dma;
pub mod e1000e;
pub mod frame_queue;
pub mod input;
pub mod network;
pub mod nvme;
pub mod pci;
pub mod ps2;
pub mod registers;
pub mod usb;
pub mod virtio_net;

#[cfg(target_os = "none")]
pub mod wait;

#[cfg(target_os = "none")]
pub use kernel_drivers::*;

#[cfg(target_os = "none")]
mod kernel_drivers {
    use super::block::BlockDevice;
    use super::dma::OutOfDmaMemory;
    use super::e1000e;
    use super::network::NetworkDevice;
    use super::pci::config::MappedConfigSpace;
    use super::pci::enumerate::find_functions;
    use super::pci::{FunctionInfo, PciDevice, PciError};
    use super::ps2;
    use super::usb::xhci;
    use super::virtio_net;
    use super::{ahci, nvme};
    use crate::acpi_tables::{DeviceHardware, IoApicLocation, TableReader, find_device_hardware};
    use crate::arch::apic;
    use crate::arch::io_apic::{self, IoApic, NoSuchInput, Polarity};
    use crate::interrupts::InterruptLine;
    use crate::log::{self, Level};
    use crate::memory::{self, MemoryError};
    use crate::sync::SpinLock;
    use crate::task::SpawnError;
    use crate::{info, warning};
    use alloc::sync::Arc;
    use alloc::vec::Vec;
    use bootinfo::MemoryRegion;
    use bootinfo::layout::DIRECT_MAP_BASE;
    use core::fmt;
    use core::ptr::with_exposed_provenance_mut;

    /// A driver for PCI functions of one kind.
    struct PciDriver {
        name: &'static str,
        matches: fn(&FunctionInfo) -> bool,
        /// Sets the device up and registers what it offers. If it fails, the caller stops the device.
        attach: fn(PciDevice) -> Result<(), DriverError>,
    }

    const PCI_DRIVERS: &[PciDriver] = &[
        PciDriver { name: "NVMe", matches: nvme::matches, attach: nvme::attach },
        PciDriver { name: "AHCI", matches: ahci::matches, attach: ahci::attach },
        PciDriver { name: "USB controller", matches: xhci::is_controller, attach: xhci::attach },
        PciDriver { name: "Intel 82574L", matches: e1000e::is_82574, attach: e1000e::attach },
        PciDriver {
            name: "virtio network card",
            matches: virtio_net::is_network_card,
            attach: virtio_net::attach,
        },
    ];

    static BLOCK_DEVICES: SpinLock<Vec<Arc<dyn BlockDevice>>> = SpinLock::new(Vec::new());
    static NETWORK_DEVICES: SpinLock<Vec<Arc<dyn NetworkDevice>>> = SpinLock::new(Vec::new());
    static IO_APICS: SpinLock<Vec<IoApic<MappedIoApic>>> = SpinLock::new(Vec::new());
    #[cfg(feature = "guest-tests")]
    static DEVICES_WITHOUT_DRIVER: SpinLock<Vec<PciDevice>> = SpinLock::new(Vec::new());

    /// Why a device can't be used.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DriverError {
        Pci(PciError),
        /// The device didn't get to what the text names in time.
        TimedOut(&'static str),
        /// The device lacks something, or has something that the driver can't handle.
        Unsupported(&'static str),
        /// The device said something that can't be right.
        Invalid(&'static str),
        /// The device refused or failed a command.
        Failed(&'static str),
        DmaMemory(OutOfDmaMemory),
        Thread(SpawnError),
        NoInterruptLine,
    }

    impl fmt::Display for DriverError {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self {
                Self::Pci(error) => write!(formatter, "{error}"),
                Self::TimedOut(what) => write!(formatter, "timed out: {what}"),
                Self::Unsupported(what) => write!(formatter, "not supported: {what}"),
                Self::Invalid(what) => write!(formatter, "invalid: {what}"),
                Self::Failed(what) => write!(formatter, "failed: {what}"),
                Self::DmaMemory(error) => write!(formatter, "{error}"),
                Self::Thread(error) => write!(formatter, "{error}"),
                Self::NoInterruptLine => formatter.write_str("no interrupt vector is left"),
            }
        }
    }

    impl From<PciError> for DriverError {
        fn from(error: PciError) -> Self {
            Self::Pci(error)
        }
    }

    impl From<OutOfDmaMemory> for DriverError {
        fn from(error: OutOfDmaMemory) -> Self {
            Self::DmaMemory(error)
        }
    }

    impl From<SpawnError> for DriverError {
        fn from(error: SpawnError) -> Self {
            Self::Thread(error)
        }
    }

    /// Starts a driver for every device that has one. Must be called by a thread that holds no lock.
    ///
    /// # Safety
    /// Must be called once, after `memory::init` has accepted `regions`.
    pub unsafe fn init(root_pointer: u64, regions: &[MemoryRegion]) {
        // SAFETY: `memory::init` has checked the regions and mapped all RAM in them. Memory with
        // ACPI tables is never allocated and is mapped read-only.
        let reader = unsafe { TableReader::new(regions, DIRECT_MAP_BASE as usize) };
        let hardware = match find_device_hardware(reader, root_pointer) {
            Ok(hardware) => hardware,
            Err(error) => {
                warning!("no devices: {error}");
                return;
            }
        };
        attach_io_apics(&hardware.io_apics);
        let keyboard_interrupt = hardware.keyboard_interrupt;
        attach_pci_devices(hardware);
        // Comes after the USB controllers, whose firmware may have played a PS/2 keyboard until then.
        ps2::init(keyboard_interrupt);
    }

    fn attach_io_apics(locations: &[IoApicLocation]) {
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

    fn attach_pci_devices(hardware: DeviceHardware) {
        if hardware.pci_segments.is_empty() {
            info!("no PCI Express configuration space, so no PCI devices");
            return;
        }
        let segments = hardware.pci_segments.clone();
        // SAFETY: the segments come from the ACPI tables, and this runs once.
        let space = Arc::new(unsafe { MappedConfigSpace::new(hardware.pci_segments) });
        for segment in segments {
            for function in find_functions(&*space, segment.number, &segment.buses) {
                log::write_to_serial(Level::Info, format_args!("pci {function}"));
                // SAFETY: the search finds every function once, and this runs once.
                unsafe { attach_pci_device(function, &space) };
            }
        }
    }

    /// # Safety
    /// Must be called once for each function.
    unsafe fn attach_pci_device(function: FunctionInfo, space: &Arc<MappedConfigSpace>) {
        // SAFETY: the caller vouches that this is the only value for the function.
        let device = unsafe { PciDevice::new(function, space.clone()) };
        let Some(driver) = PCI_DRIVERS.iter().find(|driver| (driver.matches)(&function)) else {
            #[cfg(feature = "guest-tests")]
            DEVICES_WITHOUT_DRIVER.lock().push(device);
            return;
        };
        if let Err(error) = (driver.attach)(device) {
            warning!("{} at {}: {error}", driver.name, function.address);
            // SAFETY: a driver that fails drops its value.
            let device = unsafe { PciDevice::new(function, space.clone()) };
            // It may still do what the firmware or the driver has told it.
            device.stop_dma();
        }
    }

    /// Hands a device that has no driver to a test.
    #[cfg(feature = "guest-tests")]
    pub fn take_device_without_driver(vendor: u16, device: u16) -> Option<PciDevice> {
        let mut devices = DEVICES_WITHOUT_DRIVER.lock();
        let is_wanted =
            |entry: &PciDevice| (entry.info().vendor, entry.info().device) == (vendor, device);
        let index = devices.iter().position(is_wanted)?;
        Some(devices.swap_remove(index))
    }

    pub fn register_block_device(device: Arc<dyn BlockDevice>) {
        BLOCK_DEVICES.lock().push(device);
    }

    /// All disks, in the order in which they were found.
    pub fn block_devices() -> Vec<Arc<dyn BlockDevice>> {
        BLOCK_DEVICES.lock().clone()
    }

    pub fn register_network_device(device: Arc<dyn NetworkDevice>) {
        NETWORK_DEVICES.lock().push(device);
    }

    /// All network cards, in the order in which they were found.
    pub fn network_devices() -> Vec<Arc<dyn NetworkDevice>> {
        NETWORK_DEVICES.lock().clone()
    }
}
