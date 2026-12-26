//! Contexts: what the controller must know about a device and its endpoints.

use super::registers::Speed;
use crate::drivers::dma::DmaBuffer;
use crate::drivers::usb::descriptors::InterruptInEndpoint;

/// The number of the control endpoint among the contexts of a device. The slot has number 0.
pub const CONTROL_ENDPOINT: u8 = 1;

const CONTROL_KIND: u32 = 4;
const INTERRUPT_IN_KIND: u32 = 7;
/// The controller tries a transaction again this often before the endpoint halts.
const ERROR_LIMIT: u32 = 3;
/// Only a hint for the controller.
const AVERAGE_CONTROL_TRANSFER: u32 = 8;

/// The number of the context for the endpoint in the direction to the host.
pub fn context_number(endpoint: InterruptInEndpoint) -> u8 {
    endpoint.number * 2 + 1
}

/// Where a device is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    /// At the controller itself, not at a hub.
    pub port: u8,
    pub speed: Speed,
}

impl Place {
    fn slot_context(self, last_endpoint: u8) -> [u32; 5] {
        let speed = u32::from(self.speed.id()) << 20;
        [speed | u32::from(last_endpoint) << 27, u32::from(self.port) << 16, 0, 0, 0]
    }
}

/// `ring` is where the endpoint's transfers start, with the cycle bit.
pub fn control_context(packet_size: u16, ring: u64) -> [u32; 5] {
    let kind = ERROR_LIMIT << 1 | CONTROL_KIND << 3 | u32::from(packet_size) << 16;
    [0, kind, ring as u32, (ring >> 32) as u32, AVERAGE_CONTROL_TRANSFER]
}

pub fn interrupt_context(endpoint: InterruptInEndpoint, speed: Speed, ring: u64) -> [u32; 5] {
    let packet_size = u32::from(endpoint.packet_size);
    // Slower devices have no extra packets, and the field is reserved for them.
    let extra_packets = if speed == Speed::High { u32::from(endpoint.extra_packets) } else { 0 };
    let per_interval = packet_size * (extra_packets + 1);
    let interval = u32::from(speed.interval_exponent(endpoint.interval)) << 16;
    let kind = ERROR_LIMIT << 1 | INTERRUPT_IN_KIND << 3 | extra_packets << 8 | packet_size << 16;
    [interval, kind, ring as u32, (ring >> 32) as u32, packet_size | per_interval << 16]
}

/// Fills `buffer` with an input context that tells the controller about the slot and some endpoints,
/// each with the number of its context.
pub fn write_input(
    buffer: &mut DmaBuffer,
    context_size: usize,
    place: Place,
    endpoints: &[(u8, [u32; 5])],
) {
    buffer.clear(0, buffer.byte_length());
    const ADDED: usize = 4;
    let added = endpoints.iter().fold(1_u32, |added, (number, _)| added | 1 << number);
    buffer.write(ADDED, added);
    let last_endpoint = endpoints.iter().map(|(number, _)| *number).max().unwrap_or(0);
    // The input control context comes before the slot's.
    write_context(buffer, context_size, place.slot_context(last_endpoint));
    for (number, context) in endpoints {
        write_context(buffer, context_size * (1 + usize::from(*number)), *context);
    }
}

fn write_context(buffer: &mut DmaBuffer, offset: usize, words: [u32; 5]) {
    for (index, word) in words.into_iter().enumerate() {
        buffer.write(offset + index * size_of::<u32>(), word);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::dma::{AddressWidth, PAGE_SIZE};

    const ENDPOINT: InterruptInEndpoint =
        InterruptInEndpoint { number: 15, packet_size: 8, extra_packets: 2, interval: 10 };

    #[test]
    fn an_input_context_has_the_slot_and_the_endpoints() {
        for context_size in [32, 64] {
            let mut buffer = DmaBuffer::allocate(PAGE_SIZE, AddressWidth::Bits64).unwrap();
            let place = Place { port: 5, speed: Speed::Low };
            let number = context_number(ENDPOINT);
            assert_eq!(number, 31);
            let context = interrupt_context(ENDPOINT, Speed::Low, 0x1_0000_2001);
            let other = [1, 2, 3, 4, 5];
            write_input(&mut buffer, context_size, place, &[(number, context), (3, other)]);
            let word = |offset| buffer.read::<u32>(offset);
            assert_eq!((word(0), word(4)), (0, 1 << 31 | 1 << 3 | 1));
            assert_eq!(word(4 * context_size + 16), 5);
            assert_eq!((word(context_size), word(context_size + 4)), (31 << 27 | 2 << 20, 5 << 16));
            let endpoint = 32 * context_size;
            assert_eq!((word(endpoint), word(endpoint + 4)), (6 << 16, 8 << 16 | 7 << 3 | 3 << 1));
            assert_eq!((word(endpoint + 8), word(endpoint + 12)), (0x2001, 1));
            assert_eq!(word(endpoint + 16), 8 << 16 | 8);
            // SAFETY: no device knows the buffer.
            unsafe { buffer.release() };
        }
    }

    #[test]
    fn only_high_speed_endpoints_have_extra_packets() {
        let context = interrupt_context(ENDPOINT, Speed::High, 0);
        assert_eq!((context[1] >> 8 & 0xff, context[4]), (2, 24 << 16 | 8));
        assert_eq!(control_context(64, 1)[1], 64 << 16 | 4 << 3 | 3 << 1);
    }
}
