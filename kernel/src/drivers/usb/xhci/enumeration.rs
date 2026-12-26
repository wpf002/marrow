//! Sets up devices that were plugged in, and removes them again.

use super::contexts::{
    CONTROL_ENDPOINT, Place, context_number, control_context, interrupt_context, write_input,
};
use super::controller::{Controller, UsbError};
use super::device::{Device, KeyboardLights};
use super::interrupt_pipe::{InterruptPipe, PipeState, ReportSink};
use super::registers::Speed;
use super::trb::{CompletionCode, DEVICE_TO_HOST, Setup, Trb};
use crate::drivers::dma::{OutOfDmaMemory, PAGE_SIZE};
use crate::drivers::input::{self, Keyboard, Mouse};
use crate::drivers::usb::descriptors::{
    self, BootDevice, BootInterface, CONFIGURATION, CONFIGURATION_HEADER_SIZE, DEVICE, DEVICE_SIZE,
    DEVICE_START_SIZE, DeviceIdentity,
};
use crate::log::{self, Level};
use crate::{info, warning};
use alloc::vec;
use alloc::vec::Vec;
use core::time::Duration;

/// A device may take 2 ms to get used to its address.
const ADDRESS_RECOVERY_TIME: Duration = Duration::from_millis(5);

const HOST_TO_DEVICE: u8 = 0x00;
const HOST_TO_ENDPOINT: u8 = 0x02;
/// Requests that only HID devices know.
const HOST_TO_HID_INTERFACE: u8 = 0x21;
const CLEAR_FEATURE: u8 = 1;
const GET_DESCRIPTOR: u8 = 6;
const SET_CONFIGURATION: u8 = 9;
const SET_REPORT: u8 = 0x09;
const SET_IDLE: u8 = 0x0a;
const SET_PROTOCOL: u8 = 0x0b;
const ENDPOINT_HALT: u16 = 0;
const BOOT_PROTOCOL: u16 = 0;
/// Reports come only when something changes.
const NO_REPEATS: u16 = 0;
/// The report for the lights, which has no number.
const OUTPUT_REPORT: u16 = 2 << 8;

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

    /// Frees everything that a device had. Its keys and buttons are released first, because the
    /// controller can take a while to answer.
    pub fn remove_device(&mut self, slot: u8) -> Result<(), UsbError> {
        let Some(device) = self.devices[usize::from(slot)].take() else { return Ok(()) };
        device.pipes.iter().for_each(InterruptPipe::release_all);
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
        let configuration = &configuration[..length];
        let interfaces = descriptors::find_boot_interfaces(configuration);
        match descriptors::configuration_value(configuration) {
            Some(value) if !interfaces.is_empty() => {
                self.configure(slot, place, value, &interfaces)?;
                self.start_interfaces(slot, place, identity, &interfaces)
            }
            _ => {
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
        write_input(input, context_size, place, &[(CONTROL_ENDPOINT, context)]);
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

    /// Gives every interface a pipe and selects the configuration.
    fn configure(
        &mut self,
        slot: u8,
        place: Place,
        value: u8,
        interfaces: &[BootInterface],
    ) -> Result<(), UsbError> {
        let context_size = self.layout.context_size;
        let mut contexts = Vec::with_capacity(interfaces.len());
        for BootInterface { kind, endpoint, .. } in interfaces {
            let sink = match kind {
                BootDevice::Keyboard => Keyboard::attach().map(ReportSink::Keyboard),
                BootDevice::Mouse => Mouse::attach().map(ReportSink::Mouse),
            };
            let sink = sink.ok_or(UsbError::Device("there are too many keyboards or mice"))?;
            let mut pipe = InterruptPipe::allocate(*endpoint, self.layout.address_width, sink)?;
            let context = interrupt_context(*endpoint, place.speed, pipe.ring.position());
            contexts.push((context_number(*endpoint), context));
            pipe.fill();
            // From here on the pipe goes away together with the device.
            self.device(slot).pipes.push(pipe);
        }
        let device = self.device(slot);
        write_input(&mut device.input_context, context_size, place, &contexts);
        let input = device.input_context.physical_address(0);
        self.execute("setting up the endpoints", Trb::configure_endpoint(slot, input))?;
        let select = Setup {
            kind: HOST_TO_DEVICE,
            request: SET_CONFIGURATION,
            value: value.into(),
            index: 0,
        };
        self.request("selecting the configuration", slot, select)
    }

    /// Fails only if no interface works.
    fn start_interfaces(
        &mut self,
        slot: u8,
        place: Place,
        DeviceIdentity { vendor, product }: DeviceIdentity,
        interfaces: &[BootInterface],
    ) -> Result<(), UsbError> {
        let mut last_error = None;
        let mut has_started = false;
        for interface in interfaces {
            let name = match interface.kind {
                BootDevice::Keyboard => "keyboard",
                BootDevice::Mouse => "mouse",
            };
            match self.start_interface(slot, interface) {
                Ok(()) => {
                    has_started = true;
                    info!("USB {name} {vendor:04x}:{product:04x} at port {}", place.port);
                }
                Err(error @ (UsbError::Refused(..) | UsbError::Device(_))) => {
                    last_error = Some(error);
                }
                Err(error) => return Err(error),
            }
        }
        match last_error {
            Some(error) if !has_started => Err(error),
            Some(error) => {
                warning!("USB port {}: a part of the device doesn't work: {error}", place.port);
                Ok(())
            }
            None => Ok(()),
        }
    }

    fn start_interface(&mut self, slot: u8, interface: &BootInterface) -> Result<(), UsbError> {
        let to_interface = |request, value| Setup {
            kind: HOST_TO_HID_INTERFACE,
            request,
            value,
            index: interface.number.into(),
        };
        let boot_protocol = to_interface(SET_PROTOCOL, BOOT_PROTOCOL);
        self.request("selecting the boot protocol", slot, boot_protocol)?;
        match self.request("turning off repeats", slot, to_interface(SET_IDLE, NO_REPEATS)) {
            // Not every device knows this request or answers it. Repeated reports change nothing.
            Ok(()) | Err(UsbError::Refused(..) | UsbError::Device(_)) => {}
            Err(error) => return Err(error),
        }
        if interface.kind == BootDevice::Keyboard {
            let lights = KeyboardLights { interface: interface.number, shown: None };
            self.device(slot).lights = Some(lights);
        }
        self.ring_doorbell(slot, context_number(interface.endpoint));
        Ok(())
    }

    /// Tells a keyboard what its lights should show. One that refuses isn't asked again.
    pub fn show_lights(&mut self, slot: u8) -> Result<(), UsbError> {
        let Some(KeyboardLights { interface, .. }) = self.device(slot).lights else {
            return Ok(());
        };
        let wanted = input::lights();
        self.device(slot).lights = Some(KeyboardLights { interface, shown: Some(wanted) });
        let setup = Setup {
            kind: HOST_TO_HID_INTERFACE,
            request: SET_REPORT,
            value: OUTPUT_REPORT,
            index: interface.into(),
        };
        let report = u8::from(wanted.num_lock) | u8::from(wanted.caps_lock) << 1;
        match self.write("setting the lights", slot, setup, &[report]) {
            Err(error @ UsbError::Controller(_)) => Err(error),
            Err(UsbError::Refused(..) | UsbError::Device(_)) => {
                self.device(slot).lights = None;
                Ok(())
            }
            Ok(()) | Err(UsbError::Unplugged) => Ok(()),
        }
    }

    /// Makes an endpoint work again after an error, unless there were too many.
    pub fn recover_pipe(&mut self, slot: u8, endpoint: u8) -> Result<(), UsbError> {
        let port = self.device(slot).place.port;
        match self.restart_pipe(slot, endpoint) {
            Ok(()) | Err(UsbError::Unplugged) => Ok(()),
            Err(error @ UsbError::Controller(_)) => Err(error),
            Err(error) => {
                if self.port_status(port).is_connected() {
                    warning!("USB port {port}: the device has failed: {error}");
                }
                self.give_up_port(port);
                self.remove_device(slot)
            }
        }
    }

    fn restart_pipe(&mut self, slot: u8, endpoint: u8) -> Result<(), UsbError> {
        // Errors are also what an unplugged device looks like at first.
        self.pause(PAUSE_AFTER_ERROR)?;
        let port = self.device(slot).place.port;
        if self.port(port).has_changed {
            return Ok(());
        }
        let Some(pipe) = self.device(slot).pipe(endpoint) else { return Ok(()) };
        let address = pipe.endpoint.address();
        let PipeState::Halted(code) = pipe.state else { return Ok(()) };
        if pipe.errors_in_a_row > MOST_PIPE_ERRORS {
            return Err(UsbError::Refused("reading reports", code));
        }
        self.restart_endpoint(slot, endpoint)?;
        if code == CompletionCode::STALL {
            let setup = Setup {
                kind: HOST_TO_ENDPOINT,
                request: CLEAR_FEATURE,
                value: ENDPOINT_HALT,
                index: address.into(),
            };
            self.request("clearing a halt", slot, setup)?;
        }
        if let Some(pipe) = self.device(slot).pipe(endpoint) {
            pipe.fill();
        }
        self.ring_doorbell(slot, endpoint);
        Ok(())
    }
}
