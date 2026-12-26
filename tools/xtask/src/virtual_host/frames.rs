//! Frames built and read without any code of the guest's network stack, so a mistake there can't
//! hide.

pub type HardwareAddress = [u8; 6];
pub type Address = [u8; 4];
pub type Endpoint = (Address, u16);

pub const BROADCAST: Address = [255; 4];
pub const HARDWARE_BROADCAST: HardwareAddress = [255; 6];
pub const IPV4: [u8; 2] = [8, 0];
pub const ARP: [u8; 2] = [8, 6];
pub const ICMP: u8 = 1;
pub const TCP: u8 = 6;
pub const UDP: u8 = 17;
pub const SYN: u8 = 2;
pub const RST: u8 = 4;
pub const PSH: u8 = 8;
pub const ACK: u8 = 16;
/// Where the packet starts in a frame, and where the payload of one without options does.
pub const PACKET: usize = 14;
pub const PAYLOAD: usize = 34;

/// The hardware addresses of a frame, the receiver first as on the cable.
#[derive(Clone, Copy)]
pub struct Way {
    pub to: HardwareAddress,
    pub from: HardwareAddress,
}

fn checksum(bytes: &[u8]) -> [u8; 2] {
    let mut sum: u32 = bytes
        .chunks(2)
        .map(|pair| u32::from(pair[0]) << 8 | u32::from(pair.get(1).copied().unwrap_or(0)))
        .sum();
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    (!(sum as u16)).to_be_bytes()
}

pub fn ipv4(way: Way, from: Address, to: Address, protocol: u8, payload: &[u8]) -> Vec<u8> {
    let mut header = vec![0x45, 0, 0, 0, 0, 1, 0, 0, 64, protocol, 0, 0];
    header[2..4].copy_from_slice(&(20 + payload.len() as u16).to_be_bytes());
    header.extend([from, to].concat());
    let sum = checksum(&header);
    header[10..12].copy_from_slice(&sum);
    [&way.to[..], &way.from, &IPV4, &header, payload].concat()
}

/// Fills in the checksum of a payload that UDP or TCP protects together with the addresses.
fn protect(from: Address, to: Address, protocol: u8, place: usize, payload: &mut [u8]) {
    let length = (payload.len() as u16).to_be_bytes();
    let sum = checksum(&[&from[..], &to, &[0, protocol], &length, payload].concat());
    payload[place..place + 2].copy_from_slice(&sum);
}

pub fn udp(way: Way, from: Endpoint, to: Endpoint, data: &[u8]) -> Vec<u8> {
    let length = (8 + data.len() as u16).to_be_bytes();
    let ports = [from.1.to_be_bytes(), to.1.to_be_bytes()].concat();
    let mut payload = [&ports[..], &length, &[0, 0], data].concat();
    protect(from.0, to.0, UDP, 6, &mut payload);
    ipv4(way, from.0, to.0, UDP, &payload)
}

/// What a datagram in a frame to somebody has.
pub struct Datagram {
    pub from: Endpoint,
    pub to: Endpoint,
    pub data: Vec<u8>,
}

fn part<const COUNT: usize>(frame: &[u8], at: usize) -> Option<[u8; COUNT]> {
    frame.get(at..at + COUNT)?.try_into().ok()
}

fn is_packet(frame: &[u8], protocol: u8) -> bool {
    frame.get(12..14) == Some(&IPV4) && frame.get(23) == Some(&protocol)
}

/// The two ends of a packet without options.
fn endpoints(frame: &[u8]) -> Option<(Endpoint, Endpoint)> {
    let port = |at| part(frame, at).map(u16::from_be_bytes);
    Some(((part(frame, 26)?, port(PAYLOAD)?), (part(frame, 30)?, port(PAYLOAD + 2)?)))
}

pub fn read_udp(frame: &[u8]) -> Option<Datagram> {
    let (from, to) = endpoints(frame).filter(|_| is_packet(frame, UDP))?;
    let length = u16::from_be_bytes(part(frame, PAYLOAD + 4)?);
    let data = frame.get(PAYLOAD + 8..PAYLOAD + usize::from(length))?.to_vec();
    Some(Datagram { from, to, data })
}

/// The fields of a segment that matter to somebody who forges one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub from: Endpoint,
    pub to: Endpoint,
    pub sequence: u32,
    pub acknowledgement: u32,
    pub flags: u8,
}

pub fn read_tcp(frame: &[u8]) -> Option<Segment> {
    let (from, to) = endpoints(frame).filter(|_| is_packet(frame, TCP))?;
    let number = |at| part(frame, at).map(u32::from_be_bytes);
    let (sequence, acknowledgement) = (number(PAYLOAD + 4)?, number(PAYLOAD + 8)?);
    Some(Segment { from, to, sequence, acknowledgement, flags: *frame.get(PAYLOAD + 13)? })
}

pub fn tcp(way: Way, segment: &Segment, data: &[u8]) -> Vec<u8> {
    const WINDOW: [u8; 2] = [0x7f, 0xff];
    let Segment { from, to, sequence, acknowledgement, flags } = *segment;
    let mut payload = [from.1.to_be_bytes(), to.1.to_be_bytes()].concat();
    payload.extend([sequence.to_be_bytes(), acknowledgement.to_be_bytes()].concat());
    payload.extend([0x50, flags, WINDOW[0], WINDOW[1], 0, 0, 0, 0]);
    payload.extend(data);
    protect(from.0, to.0, TCP, 16, &mut payload);
    ipv4(way, from.0, to.0, TCP, &payload)
}

/// Says that the host with an address can't be reached, about a segment that it was sent.
pub fn unreachable(way: Way, segment: &Segment) -> Vec<u8> {
    const HOST_UNREACHABLE: [u8; 8] = [3, 1, 0, 0, 0, 0, 0, 0];
    let quoted = tcp(way, segment, &[]);
    let mut payload = [&HOST_UNREACHABLE[..], &quoted[PACKET..PAYLOAD + 8]].concat();
    let sum = checksum(&payload);
    payload[2..4].copy_from_slice(&sum);
    ipv4(way, segment.to.0, segment.from.0, ICMP, &payload)
}

/// A reply that says who has an address.
pub fn arp_reply(way: Way, owner: Address, asker: Address) -> Vec<u8> {
    let start = [0, 1, 8, 0, 6, 4, 0, 2];
    [&way.to[..], &way.from, &ARP, &start, &way.from, &owner, &way.to, &asker].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAY: Way = Way { to: [1; 6], from: [2; 6] };

    #[test]
    fn checksums_are_right() {
        // From the example in RFC 1071.
        assert_eq!(checksum(&[0, 1, 0xf2, 3, 0xf4, 0xf5, 0xf6, 0xf7]), [0x22, 0x0d]);
        let frame = udp(WAY, ([10, 0, 0, 1], 5), ([10, 0, 0, 2], 6), b"odd");
        assert_eq!(checksum(&frame[PACKET..PAYLOAD]), [0, 0]);
        let around = [&frame[26..PAYLOAD], &[0, UDP, 0, 11], &frame[PAYLOAD..]].concat();
        assert_eq!(checksum(&around), [0, 0]);
    }

    #[test]
    fn what_is_built_is_read_again() {
        let (from, to) = (([10, 0, 0, 1], 0x1234), ([10, 0, 0, 2], 80));
        let datagram = read_udp(&udp(WAY, from, to, b"text")).unwrap();
        assert_eq!((datagram.from, datagram.to, &datagram.data[..]), (from, to, &b"text"[..]));
        let segment = Segment { from, to, sequence: 7, acknowledgement: 1 << 31, flags: ACK };
        let frame = tcp(WAY, &segment, b"text");
        assert_eq!(read_tcp(&frame), Some(segment));
        assert!(read_udp(&frame).is_none() && read_tcp(&frame[..40]).is_none());
    }
}
