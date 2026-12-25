//! The device's registers and the steps of its initialization.

use super::layout::{CAPABILITY_WORDS, Location, Structure};
use super::queue::Queue;
use crate::drivers::error::DriverError;
use crate::drivers::pci::PciDevice;
use crate::drivers::pci::capability::VENDOR_SPECIFIC;
use crate::drivers::registers::{MappedRegisters, Registers};
use crate::drivers::wait::wait_for;
use core::time::Duration;

const DEVICE_FEATURE_SELECT: u64 = 0;
const DEVICE_FEATURE: u64 = 4;
const DRIVER_FEATURE_SELECT: u64 = 8;
const DRIVER_FEATURE: u64 = 12;
const CONFIGURATION_VECTOR: u64 = 16;
const DEVICE_STATUS: u64 = 20;
const CONFIGURATION_GENERATION: u64 = 21;
const QUEUE_SELECT: u64 = 22;
const QUEUE_SIZE: u64 = 24;
const QUEUE_VECTOR: u64 = 26;
const QUEUE_ENABLE: u64 = 28;
const QUEUE_NOTIFY_OFFSET: u64 = 30;
/// Descriptors, available ring and used ring.
const QUEUE_ADDRESSES: [u64; 3] = [32, 40, 48];
const COMMON_SIZE: u32 = 56;

const STATUS_ACKNOWLEDGED: u8 = 1;
const STATUS_HAS_DRIVER: u8 = 2;
const STATUS_DRIVER_OK: u8 = 4;
const STATUS_FEATURES_OK: u8 = 8;
const STATUS_NEEDS_RESET: u8 = 64;

/// The only message that the driver uses.
const VECTOR: u16 = 0;
const RESET_TIME: Duration = Duration::from_secs(1);
const CONFIGURATION_TRIES: usize = 10;
const CONFIGURATION_SPACE_SIZE: u16 = 256;

/// A part of a BAR.
struct Region {
    registers: MappedRegisters,
    start: u64,
    byte_length: u32,
}

impl Region {
    fn map(device: &PciDevice, location: Location, smallest: u32) -> Result<Self, DriverError> {
        // SAFETY: the driver gives the device only addresses of its queues, which are never freed.
        let registers = unsafe { device.map_bar(location.bar) }?;
        let Location { offset, byte_length, .. } = location;
        if byte_length < smallest || !registers.contains(offset.into(), byte_length.into()) {
            return Err(DriverError::Invalid("a structure doesn't fit into its BAR"));
        }
        Ok(Self { registers, start: offset.into(), byte_length })
    }
}

/// Where the device hears about new buffers in a queue.
pub struct Doorbell {
    queue: u16,
    offset: u64,
}

pub struct Transport {
    common: Region,
    notify: Region,
    notify_distance: u32,
    configuration: Region,
}

impl Transport {
    /// `configuration_size` is what the driver reads of the device's own structure.
    pub fn find(device: &PciDevice, configuration_size: u32) -> Result<Self, DriverError> {
        let (mut common, mut notify, mut configuration) = (None, None, None);
        for capability in device.capabilities().filter(|it| it.id == VENDOR_SPECIFIC) {
            let start = capability.offset;
            if start + (CAPABILITY_WORDS * 4) as u16 > CONFIGURATION_SPACE_SIZE {
                continue;
            }
            let words =
                core::array::from_fn(|index| device.read_config_u32(start + 4 * index as u16));
            let Some(location) = Location::parse(words) else { continue };
            // The device lists what it prefers first.
            match location.structure {
                Structure::Common => common.get_or_insert(location),
                Structure::Notify(distance) => &mut notify.get_or_insert((location, distance)).0,
                Structure::Device => configuration.get_or_insert(location),
            };
        }
        let (Some(common), Some((notify, notify_distance)), Some(configuration)) =
            (common, notify, configuration)
        else {
            return Err(DriverError::Unsupported("a device without the modern interface"));
        };
        Ok(Self {
            common: Region::map(device, common, COMMON_SIZE)?,
            notify: Region::map(device, notify, size_of::<u16>() as u32)?,
            notify_distance,
            configuration: Region::map(device, configuration, configuration_size)?,
        })
    }

    fn read_u16(&self, register: u64) -> u16 {
        self.common.registers.read_u16(self.common.start + register)
    }

    fn write_u16(&self, register: u64, value: u16) {
        self.common.registers.write_u16(self.common.start + register, value);
    }

    fn read_u32(&self, register: u64) -> u32 {
        self.common.registers.read_u32(self.common.start + register)
    }

    fn write_u32(&self, register: u64, value: u32) {
        self.common.registers.write_u32(self.common.start + register, value);
    }

    fn status(&self) -> u8 {
        self.common.registers.read_u8(self.common.start + DEVICE_STATUS)
    }

    fn add_status(&self, status: u8) {
        let status = self.status() | status;
        self.common.registers.write_u8(self.common.start + DEVICE_STATUS, status);
    }

    /// Returns false if the device doesn't confirm it.
    pub fn reset(&self) -> bool {
        self.common.registers.write_u8(self.common.start + DEVICE_STATUS, 0);
        wait_for(RESET_TIME, || self.status() == 0)
    }

    /// Resets the device and agrees on features.
    pub fn negotiate(
        &self,
        choose: impl Fn(u64) -> Result<u64, &'static str>,
    ) -> Result<u64, DriverError> {
        if !self.reset() {
            return Err(DriverError::TimedOut("the reset doesn't end"));
        }
        self.add_status(STATUS_ACKNOWLEDGED);
        self.add_status(STATUS_HAS_DRIVER);
        let mut offered = 0;
        for half in 0..2 {
            self.write_u32(DEVICE_FEATURE_SELECT, half);
            offered |= u64::from(self.read_u32(DEVICE_FEATURE)) << (32 * half);
        }
        let features = choose(offered).map_err(DriverError::Unsupported)?;
        for half in 0..2 {
            self.write_u32(DRIVER_FEATURE_SELECT, half);
            self.write_u32(DRIVER_FEATURE, (features >> (32 * half)) as u32);
        }
        self.add_status(STATUS_FEATURES_OK);
        if self.status() & STATUS_FEATURES_OK == 0 {
            return Err(DriverError::Failed("the device refuses the features"));
        }
        Ok(features)
    }

    /// Must come after `negotiate`. The queue must never be freed.
    pub fn add_queue(
        &self,
        number: u16,
        device_writes: bool,
    ) -> Result<(Queue, Doorbell), DriverError> {
        self.write_u16(QUEUE_SELECT, number);
        let largest_size = self.read_u16(QUEUE_SIZE);
        if largest_size == 0 || self.read_u16(QUEUE_ENABLE) != 0 {
            return Err(DriverError::Invalid("a queue is missing"));
        }
        let place = u64::from(self.read_u16(QUEUE_NOTIFY_OFFSET)) * u64::from(self.notify_distance);
        if place % 2 != 0 || place + size_of::<u16>() as u64 > self.notify.byte_length.into() {
            return Err(DriverError::Invalid("a doorbell is outside its structure"));
        }
        let queue = Queue::allocate(largest_size, device_writes)?;
        self.write_u16(QUEUE_SIZE, queue.size());
        for (register, address) in QUEUE_ADDRESSES.into_iter().zip(queue.addresses()) {
            self.common.registers.write_u64(self.common.start + register, address);
        }
        Ok((queue, Doorbell { queue: number, offset: self.notify.start + place }))
    }

    /// Makes changes of the configuration and the queue raise the message. Returns false if the
    /// device can't.
    pub fn use_message(&self, queue: u16) -> bool {
        self.write_u16(CONFIGURATION_VECTOR, VECTOR);
        self.write_u16(QUEUE_SELECT, queue);
        self.write_u16(QUEUE_VECTOR, VECTOR);
        self.read_u16(CONFIGURATION_VECTOR) == VECTOR && self.read_u16(QUEUE_VECTOR) == VECTOR
    }

    pub fn start(&self, queues: &[u16]) {
        for &queue in queues {
            self.write_u16(QUEUE_SELECT, queue);
            self.write_u16(QUEUE_ENABLE, 1);
        }
        self.add_status(STATUS_DRIVER_OK);
    }

    /// False if the device has failed, was reset or is gone.
    pub fn is_running(&self) -> bool {
        self.status() & (STATUS_DRIVER_OK | STATUS_NEEDS_RESET) == STATUS_DRIVER_OK
    }

    pub fn ring(&self, doorbell: &Doorbell) {
        self.notify.registers.write_u16(doorbell.offset, doorbell.queue);
    }

    /// Reads bytes that belong together. Returns `None` if they change all the time.
    pub fn read_configuration<const SIZE: usize>(&self, offset: u64) -> Option<[u8; SIZE]> {
        let generation =
            || self.common.registers.read_u8(self.common.start + CONFIGURATION_GENERATION);
        (0..CONFIGURATION_TRIES).find_map(|_| {
            let before = generation();
            let start = self.configuration.start + offset;
            let registers = &self.configuration.registers;
            let bytes = core::array::from_fn(|index| registers.read_u8(start + index as u64));
            (generation() == before).then_some(bytes)
        })
    }

    pub fn read_configuration_u16(&self, offset: u64) -> u16 {
        self.configuration.registers.read_u16(self.configuration.start + offset)
    }
}
