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
pub mod error;
#[cfg(target_os = "none")]
pub mod legacy_interrupts;
#[cfg(target_os = "none")]
pub mod registry;
#[cfg(target_os = "none")]
pub mod wait;

#[cfg(target_os = "none")]
pub use kernel_drivers::*;

#[cfg(target_os = "none")]
mod kernel_drivers {
    use super::e1000e;
    use super::error::DriverError;
    use super::legacy_interrupts::attach_io_apics;
    use super::pci::config::MappedConfigSpace;
    use super::pci::enumerate::find_functions;
    use super::pci::{FunctionInfo, PciDevice};
    use super::ps2;
    use super::usb::xhci;
    use super::virtio_net;
    use super::{ahci, nvme};
    use crate::acpi_tables::{DeviceHardware, LegacyInterrupt, TableReader, find_device_hardware};
    use crate::log::{self, Level};
    use crate::sync::SpinLock;
    use crate::{info, warning};
    use alloc::sync::Arc;
    #[cfg(feature = "guest-tests")]
    use alloc::vec::Vec;
    use bootinfo::MemoryRegion;
    use bootinfo::layout::DIRECT_MAP_BASE;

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

    static SERIAL_INTERRUPT: SpinLock<Option<LegacyInterrupt>> = SpinLock::new(None);

    #[cfg(feature = "guest-tests")]
    static DEVICES_WITHOUT_DRIVER: SpinLock<Vec<PciDevice>> = SpinLock::new(Vec::new());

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
        let ps2_interrupts = [hardware.keyboard_interrupt, hardware.mouse_interrupt];
        *SERIAL_INTERRUPT.lock() = Some(hardware.serial_interrupt);
        attach_pci_devices(hardware);
        // Comes after the USB controllers, whose firmware may have played a PS/2 keyboard until then.
        ps2::init(ps2_interrupts);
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

    /// The interrupt of the first serial port, if the ACPI tables could be read.
    pub fn serial_interrupt() -> Option<LegacyInterrupt> {
        *SERIAL_INTERRUPT.lock()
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
}
