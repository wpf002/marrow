//! What a device says about itself. None of it can be trusted.

use alloc::vec::Vec;

pub const DEVICE: u8 = 1;
pub const CONFIGURATION: u8 = 2;
const INTERFACE: u8 = 4;
const ENDPOINT: u8 = 5;

pub const DEVICE_SIZE: usize = 18;
/// Enough to find out how large packets to the control endpoint can be.
pub const DEVICE_START_SIZE: usize = 8;
pub const CONFIGURATION_HEADER_SIZE: usize = 9;
const INTERFACE_SIZE: usize = 9;
const ENDPOINT_SIZE: usize = 7;

/// Class, subclass and protocol of interfaces that have the boot protocol.
const BOOT_KEYBOARD: [u8; 3] = [3, 1, 1];
const BOOT_MOUSE: [u8; 3] = [3, 1, 2];

const ENDPOINT_IN: u8 = 1 << 7;
const ENDPOINT_NUMBER: u8 = 0x0f;
const TRANSFER_KIND: u8 = 0b11;
const INTERRUPT_TRANSFERS: u8 = 0b11;
const PACKET_SIZE: u16 = 0x7ff;
const EXTRA_PACKETS_SHIFT: u16 = 11;
const EXTRA_PACKETS: u16 = 0b11;
const MOST_EXTRA_PACKETS: u16 = 2;
/// Which speeds above high don't change.
const LARGEST_PACKET: u16 = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceIdentity {
    pub vendor: u16,
    pub product: u16,
}

pub fn parse_device(descriptor: &[u8]) -> Option<DeviceIdentity> {
    if descriptor.len() < DEVICE_SIZE || descriptor[1] != DEVICE {
        return None;
    }
    Some(DeviceIdentity { vendor: word(descriptor, 8), product: word(descriptor, 10) })
}

/// The field of the device descriptor that says how large packets to the control endpoint can be.
/// Its meaning depends on the speed.
pub fn control_packet_field(descriptor_start: &[u8]) -> Option<u8> {
    (descriptor_start.len() >= DEVICE_START_SIZE && descriptor_start[1] == DEVICE)
        .then(|| descriptor_start[7])
}

/// How many bytes the whole configuration has, according to its header.
pub fn configuration_length(header: &[u8]) -> Option<usize> {
    if header.len() < CONFIGURATION_HEADER_SIZE || header[1] != CONFIGURATION {
        return None;
    }
    Some(usize::from(word(header, 2))).filter(|length| *length >= CONFIGURATION_HEADER_SIZE)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InterruptInEndpoint {
    /// From 1 to 15.
    pub number: u8,
    /// From 1 to 1024.
    pub packet_size: u16,
    /// Packets that can follow the first one in the same interval, up to 2.
    pub extra_packets: u8,
    /// In units that depend on the speed.
    pub interval: u8,
}

impl InterruptInEndpoint {
    /// As in requests about the endpoint.
    pub fn address(&self) -> u8 {
        self.number | ENDPOINT_IN
    }

    fn parse(descriptor: &[u8]) -> Option<Self> {
        if descriptor.len() < ENDPOINT_SIZE {
            return None;
        }
        let (address, attributes, size) = (descriptor[2], descriptor[3], word(descriptor, 4));
        let endpoint = Self {
            number: address & ENDPOINT_NUMBER,
            packet_size: size & PACKET_SIZE,
            extra_packets: (size >> EXTRA_PACKETS_SHIFT & EXTRA_PACKETS).min(MOST_EXTRA_PACKETS)
                as u8,
            interval: descriptor[6],
        };
        (address & ENDPOINT_IN != 0
            && attributes & TRANSFER_KIND == INTERRUPT_TRANSFERS
            && endpoint.number != 0
            && (1..=LARGEST_PACKET).contains(&endpoint.packet_size))
        .then_some(endpoint)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootDevice {
    Keyboard,
    Mouse,
}

/// A part of a device that acts as a keyboard or a mouse and has the boot protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootInterface {
    pub kind: BootDevice,
    pub number: u8,
    pub endpoint: InterruptInEndpoint,
}

/// Finds the first keyboard and the first mouse with the boot protocol. The search ends at the first
/// descriptor that doesn't fit.
pub fn find_boot_interfaces(configuration: &[u8]) -> Vec<BootInterface> {
    let mut found: Vec<BootInterface> = Vec::new();
    if configuration_length(configuration).is_none() {
        return found;
    }
    let mut rest = configuration;
    let mut interface = None;
    while let Some(&length) = rest.first().filter(|length| **length >= 2) {
        let Some((descriptor, next)) = rest.split_at_checked(length.into()) else { break };
        rest = next;
        match descriptor[1] {
            INTERFACE => interface = parse_boot_interface(descriptor),
            ENDPOINT => {
                let Some((kind, number)) = interface else { continue };
                let Some(endpoint) = InterruptInEndpoint::parse(descriptor) else { continue };
                // An endpoint belongs to one interface only.
                let is_free =
                    |it: &BootInterface| it.kind != kind && it.endpoint.number != endpoint.number;
                if found.iter().all(is_free) {
                    found.push(BootInterface { kind, number, endpoint });
                }
            }
            _ => {}
        }
    }
    found
}

/// The value that selects a configuration, from its header.
pub fn configuration_value(header: &[u8]) -> Option<u8> {
    configuration_length(header).map(|_| header[5])
}

fn parse_boot_interface(descriptor: &[u8]) -> Option<(BootDevice, u8)> {
    if descriptor.len() < INTERFACE_SIZE || descriptor[3] != 0 {
        return None;
    }
    let kind = match [descriptor[5], descriptor[6], descriptor[7]] {
        BOOT_KEYBOARD => BootDevice::Keyboard,
        BOOT_MOUSE => BootDevice::Mouse,
        _ => return None,
    };
    Some((kind, descriptor[2]))
}

fn word(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: [u8; 9] = [9, 2, 59, 0, 2, 7, 0, 0xa0, 50];
    const MOUSE: [u8; 9] = [9, 4, 0, 0, 1, 3, 1, 2, 0];
    const KEYBOARD: [u8; 9] = [9, 4, 1, 0, 2, 3, 1, 1, 0];
    const HID: [u8; 9] = [9, 0x21, 0x11, 1, 0, 1, 0x22, 63, 0];
    const OUT: [u8; 7] = [7, 5, 0x02, 3, 8, 0, 10];
    const IN: [u8; 7] = [7, 5, 0x81, 3, 8, 0, 10];
    const IN_2: [u8; 7] = [7, 5, 0x82, 3, 8, 0, 10];

    fn configuration(parts: &[&[u8]]) -> Vec<u8> {
        parts.concat()
    }

    fn kinds(parts: &[&[u8]]) -> Vec<(BootDevice, u8)> {
        let found = find_boot_interfaces(&configuration(parts));
        found.into_iter().map(|interface| (interface.kind, interface.number)).collect()
    }

    #[test]
    fn a_keyboard_and_a_mouse_are_found_in_one_device() {
        let bytes = configuration(&[&HEADER, &MOUSE, &HID, &IN_2, &KEYBOARD, &HID, &OUT, &IN]);
        let endpoint =
            InterruptInEndpoint { number: 1, packet_size: 8, extra_packets: 0, interval: 10 };
        let mouse = BootInterface {
            kind: BootDevice::Mouse,
            number: 0,
            endpoint: InterruptInEndpoint { number: 2, ..endpoint },
        };
        let keyboard = BootInterface { kind: BootDevice::Keyboard, number: 1, endpoint };
        assert_eq!(find_boot_interfaces(&bytes), [mouse, keyboard]);
        assert_eq!(configuration_value(&bytes), Some(7));
        assert_eq!(endpoint.address(), 0x81);
    }

    #[test]
    fn only_the_first_of_a_kind_counts_and_no_endpoint_twice() {
        assert_eq!(kinds(&[&HEADER, &MOUSE, &IN, &KEYBOARD, &IN]), [(BootDevice::Mouse, 0)]);
        assert_eq!(kinds(&[&HEADER, &MOUSE, &IN, &IN_2]), [(BootDevice::Mouse, 0)]);
        let mut other_setting = MOUSE;
        other_setting[3] = 1;
        assert_eq!(kinds(&[&HEADER, &other_setting, &IN]), []);
    }

    #[test]
    fn broken_descriptors_end_the_search() {
        let good = configuration(&[&HEADER, &KEYBOARD, &HID, &IN]);
        for length in 0..good.len() {
            assert_eq!(find_boot_interfaces(&good[..length]), [], "{length}");
        }
        for stop in [&[0, 0][..], &[1, 4], &[200, 0x21, 0]] {
            assert_eq!(kinds(&[&HEADER, &KEYBOARD, stop, &IN]), []);
            let before = kinds(&[&HEADER, &KEYBOARD, &IN, stop, &MOUSE, &IN_2]);
            assert_eq!(before, [(BootDevice::Keyboard, 1)]);
        }
        assert_eq!(kinds(&[&HEADER, &[5, 4, 1, 0, 2], &IN]), []);
    }

    #[test]
    fn unusable_endpoints_are_skipped() {
        for (offset, value) in [(2, 0x80), (2, 0x01), (3, 2), (4, 0)] {
            let mut endpoint = IN;
            endpoint[offset] = value;
            assert_eq!(kinds(&[&HEADER, &KEYBOARD, &endpoint]), []);
        }
        let mut endpoint = IN;
        [endpoint[4], endpoint[5]] = 0xffff_u16.to_le_bytes();
        assert_eq!(InterruptInEndpoint::parse(&endpoint), None);
        [endpoint[4], endpoint[5]] = 0x1c00_u16.to_le_bytes();
        let parsed = InterruptInEndpoint::parse(&endpoint).unwrap();
        assert_eq!((parsed.packet_size, parsed.extra_packets), (1024, 2));
    }

    #[test]
    fn device_and_configuration_headers_are_checked() {
        let mut device = [0; DEVICE_SIZE];
        device[..12].copy_from_slice(&[18, 1, 0, 2, 0, 0, 0, 64, 0x27, 6, 1, 0]);
        assert_eq!(parse_device(&device), Some(DeviceIdentity { vendor: 0x627, product: 1 }));
        assert_eq!(control_packet_field(&device[..8]), Some(64));
        assert_eq!((parse_device(&device[..17]), control_packet_field(&device[..7])), (None, None));
        device[1] = 2;
        assert_eq!((parse_device(&device), control_packet_field(&device)), (None, None));
        assert_eq!(configuration_length(&HEADER), Some(59));
        assert_eq!(configuration_length(&[9, 2, 8, 0, 1, 1, 0, 0, 0]), None);
        assert_eq!(configuration_length(&HEADER[..8]), None);
    }
}
