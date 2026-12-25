//! What a device says about itself. None of it can be trusted.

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

/// Class, subclass and protocol of a keyboard that has the boot protocol.
const BOOT_KEYBOARD: [u8; 3] = [3, 1, 1];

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
pub struct KeyboardInterface {
    /// The value that selects the configuration.
    pub configuration: u8,
    pub interface: u8,
    pub endpoint: InterruptInEndpoint,
}

/// Finds the first keyboard with the boot protocol. The search ends at the first descriptor that
/// doesn't fit.
pub fn find_boot_keyboard(configuration: &[u8]) -> Option<KeyboardInterface> {
    configuration_length(configuration)?;
    let mut rest = configuration;
    let mut keyboard = None;
    while let Some(&length) = rest.first().filter(|length| **length >= 2) {
        let (descriptor, next) = rest.split_at_checked(length.into())?;
        rest = next;
        match descriptor[1] {
            INTERFACE => {
                keyboard = (descriptor.len() >= INTERFACE_SIZE
                    && descriptor[3] == 0
                    && descriptor[5..8] == BOOT_KEYBOARD)
                    .then(|| descriptor[2]);
            }
            ENDPOINT => {
                let endpoint = InterruptInEndpoint::parse(descriptor);
                if let (Some(interface), Some(endpoint)) = (keyboard, endpoint) {
                    let configuration = configuration[5];
                    return Some(KeyboardInterface { configuration, interface, endpoint });
                }
            }
            _ => {}
        }
    }
    None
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

    fn configuration(parts: &[&[u8]]) -> Vec<u8> {
        parts.concat()
    }

    #[test]
    fn the_keyboard_is_found_behind_other_interfaces() {
        let bytes = configuration(&[&HEADER, &MOUSE, &HID, &IN, &KEYBOARD, &HID, &OUT, &IN]);
        let endpoint =
            InterruptInEndpoint { number: 1, packet_size: 8, extra_packets: 0, interval: 10 };
        let expected = KeyboardInterface { configuration: 7, interface: 1, endpoint };
        assert_eq!(find_boot_keyboard(&bytes), Some(expected));
        assert_eq!(endpoint.address(), 0x81);
        assert_eq!(find_boot_keyboard(&configuration(&[&HEADER, &MOUSE, &IN])), None);
    }

    #[test]
    fn broken_descriptors_end_the_search() {
        let good = configuration(&[&HEADER, &KEYBOARD, &HID, &IN]);
        for length in 0..good.len() {
            assert_eq!(find_boot_keyboard(&good[..length]), None, "{length}");
        }
        for stop in [&[0, 0][..], &[1, 4], &[200, 0x21, 0]] {
            assert_eq!(find_boot_keyboard(&configuration(&[&HEADER, &KEYBOARD, stop, &IN])), None);
        }
        let short_interface = [5, 4, 1, 0, 2];
        assert_eq!(find_boot_keyboard(&configuration(&[&HEADER, &short_interface, &IN])), None);
    }

    #[test]
    fn unusable_endpoints_are_skipped() {
        for (offset, value) in [(2, 0x80), (2, 0x01), (3, 2), (4, 0)] {
            let mut endpoint = IN;
            endpoint[offset] = value;
            assert_eq!(find_boot_keyboard(&configuration(&[&HEADER, &KEYBOARD, &endpoint])), None);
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
