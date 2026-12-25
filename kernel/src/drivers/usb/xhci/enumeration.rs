//! Sets up devices that were plugged in, and removes them again.

use super::contexts::{
    CONTROL_ENDPOINT, Place, context_number, control_context, interrupt_context, write_input,
};
use super::controller::{Controller, UsbError};
use super::device::Device;
use super::interrupt_pipe::{InterruptPipe, PipeState};
use super::registers::Speed;
use super::trb::{CompletionCode, Setup, Trb};
use crate::drivers::dma::{OutOfDmaMemory, PAGE_SIZE};
use crate::drivers::input::Keyboard;
use crate::drivers::usb::descriptors::{
    self, CONFIGURATION, CONFIGURATION_HEADER_SIZE, DEVICE, DEVICE_SIZE, DEVICE_START_SIZE,
    DeviceIdentity, KeyboardInterface,
};
use crate::log::{self, Level};
use crate::{info, warning};
use alloc::vec;
use core::time::Duration;

/// A device may take 2 ms to get used to its address.
const ADDRESS_RECOVERY_TIME: Duration = Duration::from_millis(5);

const DEVICE_TO_HOST: u8 = 0x80;
const HOST_TO_DEVICE: u8 = 0x00;
const HOST_TO_ENDPOINT: u8 = 0x02;
/// Requests that only HID devices know.
const HOST_TO_HID_INTERFACE: u8 = 0x21;
const CLEAR_FEATURE: u8 = 1;
const GET_DESCRIPTOR: u8 = 6;
const SET_CONFIGURATION: u8 = 9;
const SET_IDLE: u8 = 0x0a;
const SET_PROTOCOL: u8 = 0x0b;
const ENDPOINT_HALT: u16 = 0;
const BOOT_PROTOCOL: u16 = 0;
/// Reports come only when something changes.
const NO_REPEATS: u16 = 0;

const MOST_PIPE_ERRORS: u32 = 5;
const PAUSE_AFTER_ERROR: Duration = Duration::from_millis(20);

impl From<OutOfDmaMemory> for UsbError {
    fn from(_: OutOfDmaMemory) -> Self {
        Self::Device("there is no memory for the device")
    }
}

impl Controller {
    /// Gives the device at a port a slot and finds out what it is. Returns the slot.
    pub fn add_device(&mut self, port: u8, speed: Speed, slot_type: u8) -> Result<u8, UsbError> {
        let slot = self.execute("enabling a slot", Trb::enable_slot(slot_type))?;
        if slot == 0 || self.devices.get(usize::from(slot)).is_none_or(Option::is_some) {
            return Err(UsbError::Controller("it gave out a wrong slot"));
        }
        let place = Place { port, speed };
        let device = match Device::allocate(place, self.layout.address_width) {
            Ok(device) => device,
            Err(error) => {
                self.execute("disabling a slot", Trb::disable_slot(slot))?;
                return Err(error.into());
            }
        };
        let context = device.context.physical_address(0);
        self.devices[usize::from(slot)] = Some(device);
        self.memory.device_contexts.write(usize::from(slot) * size_of::<u64>(), context);
        match self.set_up(slot, place) {
            Ok(()) => Ok(slot),
            Err(error @ UsbError::Controller(_)) => Err(error),
            Err(error) => {
                self.remove_device(slot)?;
                Err(error)
            }
        }
    }

    /// Frees everything that a device had. Its keys are released first, because the controller can
    /// take a while to answer.
    pub fn remove_device(&mut self, slot: u8) -> Result<(), UsbError> {
        let Some(device) = self.devices[usize::from(slot)].take() else { return Ok(()) };
        if let Some(pipe) = &device.pipe {
            pipe.keyboard.release_all();
        }
        match self.execute("disabling a slot", Trb::disable_slot(slot)) {
            Ok(_) => {}
            // Its memory is lost then, but the controller may still use it.
            Err(UsbError::Refused(what, code)) => {
                warning!("USB port {}: {what} failed with code {}", device.place.port, code.0);
                return Ok(());
            }
            Err(error) => return Err(error),
        }
        self.memory.device_contexts.write(usize::from(slot) * size_of::<u64>(), 0_u64);
        // SAFETY: the controller has confirmed that the slot is disabled, so it doesn't access the
        // device's memory any more.
        unsafe { device.release() };
        Ok(())
    }

    fn set_up(&mut self, slot: u8, place: Place) -> Result<(), UsbError> {
        self.write_control_context(slot, place, place.speed.first_control_packet());
        let input = self.device(slot).input_context.physical_address(0);
        self.execute("addressing the device", Trb::address_device(slot, input))?;
        self.pause(ADDRESS_RECOVERY_TIME)?;
        self.adjust_control_packets(slot, place)?;

        let mut descriptor = [0; DEVICE_SIZE];
        let length = self.read_descriptor(slot, DEVICE, &mut descriptor)?;
        let identity = descriptors::parse_device(&descriptor[..length])
            .ok_or(UsbError::Device("the device descriptor is invalid"))?;
        let mut header = [0; CONFIGURATION_HEADER_SIZE];
        let length = self.read_descriptor(slot, CONFIGURATION, &mut header)?;
        let length = descriptors::configuration_length(&header[..length])
            .ok_or(UsbError::Device("the configuration descriptor is invalid"))?;
        let mut configuration = vec![0; length.min(PAGE_SIZE)];
        let length = self.read_descriptor(slot, CONFIGURATION, &mut configuration)?;
        match descriptors::find_boot_keyboard(&configuration[..length]) {
            Some(interface) => self.start_keyboard(slot, place, identity, interface),
            None => {
                let DeviceIdentity { vendor, product } = identity;
                log::write_to_serial(
                    Level::Info,
                    format_args!(
                        "USB device {vendor:04x}:{product:04x} at port {} has no driver",
                        place.port
                    ),
                );
                Ok(())
            }
        }
    }

    fn write_control_context(&mut self, slot: u8, place: Place, packet_size: u16) {
        let context_size = self.layout.context_size;
        let device = self.device(slot);
        let context = control_context(packet_size, device.control_ring.position());
        let input = &mut device.input_context;
        write_input(input, context_size, place, CONTROL_ENDPOINT, context);
    }

    /// The start of the descriptor fits into the smallest packet, and says how large they can be.
    fn adjust_control_packets(&mut self, slot: u8, place: Place) -> Result<(), UsbError> {
        let mut start = [0; DEVICE_START_SIZE];
        let length = self.read_descriptor(slot, DEVICE, &mut start)?;
        let packet_size = descriptors::control_packet_field(&start[..length])
            .and_then(|field| place.speed.control_packet(field))
            .ok_or(UsbError::Device("the packet size is invalid"))?;
        if packet_size == place.speed.first_control_packet() {
            return Ok(());
        }
        self.write_control_context(slot, place, packet_size);
        let input = self.device(slot).input_context.physical_address(0);
        self.execute("changing the packet size", Trb::evaluate_context(slot, input)).map(drop)
    }

    fn read_descriptor(
        &mut self,
        slot: u8,
        kind: u8,
        answer: &mut [u8],
    ) -> Result<usize, UsbError> {
        let value = u16::from(kind) << 8;
        let setup = Setup { kind: DEVICE_TO_HOST, request: GET_DESCRIPTOR, value, index: 0 };
        self.read("reading a descriptor", slot, setup, answer)
    }

    fn start_keyboard(
        &mut self,
        slot: u8,
        place: Place,
        identity: DeviceIdentity,
        KeyboardInterface { configuration, interface, endpoint }: KeyboardInterface,
    ) -> Result<(), UsbError> {
        let keyboard =
            Keyboard::attach().ok_or(UsbError::Device("there are too many keyboards"))?;
        let mut pipe = InterruptPipe::allocate(endpoint, self.layout.address_width, keyboard)?;
        let context_size = self.layout.context_size;
        let context = interrupt_context(endpoint, place.speed, pipe.ring.position());
        let number = context_number(endpoint);
        pipe.fill();
        let device = self.device(slot);
        write_input(&mut device.input_context, context_size, place, number, context);
        let input = device.input_context.physical_address(0);
        // From here on the pipe goes away together with the device.
        device.pipe = Some(pipe);
        self.execute("setting up the endpoint", Trb::configure_endpoint(slot, input))?;

        let to_device = |request, value| Setup { kind: HOST_TO_DEVICE, request, value, index: 0 };
        let select = to_device(SET_CONFIGURATION, configuration.into());
        self.request("selecting the configuration", slot, select)?;
        let to_interface = |request, value| Setup {
            kind: HOST_TO_HID_INTERFACE,
            request,
            value,
            index: interface.into(),
        };
        let boot_protocol = to_interface(SET_PROTOCOL, BOOT_PROTOCOL);
        self.request("selecting the boot protocol", slot, boot_protocol)?;
        match self.request("turning off repeats", slot, to_interface(SET_IDLE, NO_REPEATS)) {
            // Not every keyboard knows this request or answers it. Repeated reports change nothing.
            Ok(()) | Err(UsbError::Refused(..) | UsbError::Device(_)) => {}
            Err(error) => return Err(error),
        }
        self.ring_doorbell(slot, number);
        let DeviceIdentity { vendor, product } = identity;
        info!("USB keyboard {vendor:04x}:{product:04x} at port {}", place.port);
        Ok(())
    }

    /// Makes the endpoint of a keyboard work again after an error, unless there were too many.
    pub fn recover_keyboard(&mut self, slot: u8) -> Result<(), UsbError> {
        let port = self.device(slot).place.port;
        match self.restart_pipe(slot) {
            Ok(()) | Err(UsbError::Unplugged) => Ok(()),
            Err(error @ UsbError::Controller(_)) => Err(error),
            Err(error) => {
                if self.port_status(port).is_connected() {
                    warning!("USB port {port}: the keyboard has failed: {error}");
                }
                self.give_up_port(port);
                self.remove_device(slot)
            }
        }
    }

    fn restart_pipe(&mut self, slot: u8) -> Result<(), UsbError> {
        // Errors are also what an unplugged device looks like at first.
        self.pause(PAUSE_AFTER_ERROR)?;
        let port = self.device(slot).place.port;
        if self.port(port).has_changed {
            return Ok(());
        }
        let Some(pipe) = &self.device(slot).pipe else { return Ok(()) };
        let (number, address) = (pipe.number, pipe.endpoint.address());
        let PipeState::Halted(code) = pipe.state else { return Ok(()) };
        if pipe.errors_in_a_row > MOST_PIPE_ERRORS {
            return Err(UsbError::Refused("reading reports", code));
        }
        self.restart_endpoint(slot, number)?;
        if code == CompletionCode::STALL {
            let setup = Setup {
                kind: HOST_TO_ENDPOINT,
                request: CLEAR_FEATURE,
                value: ENDPOINT_HALT,
                index: address.into(),
            };
            self.request("clearing a halt", slot, setup)?;
        }
        if let Some(pipe) = &mut self.device(slot).pipe {
            pipe.fill();
        }
        self.ring_doorbell(slot, number);
        Ok(())
    }
}
