//! Frames built and read without any code of the stack, so a mistake there can't hide.

use std::time::Duration;

use netstack::{LARGEST_FRAME, Stack};

pub const OWN_HARDWARE: [u8; 6] = [2, 0, 0, 0, 0, 1];
pub const PEER_HARDWARE: [u8; 6] = [2, 0, 0, 0, 0, 2];

pub fn checksum(parts: &[&[u8]]) -> [u8; 2] {
    let bytes = parts.concat();
    let sum: u32 = bytes
        .chunks(2)
        .map(|pair| u32::from(pair[0]) * 256 + u32::from(pair.get(1).copied().unwrap_or(0)))
        .sum();
    let sum = sum % 0xffff;
    // A sum of zero only comes from zeros alone, which no packet consists of.
    let sum = if sum == 0 { 0xffff } else { sum };
    (!(sum as u16)).to_be_bytes()
}

/// A frame from the peer to the stack with a packet of IPv4.
pub fn ipv4_frame(source: [u8; 4], destination: [u8; 4], protocol: u8, payload: &[u8]) -> Vec<u8> {
    let mut header = [0x45, 0, 0, 0, 0, 1, 0, 0, 64, protocol, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    header[2..4].copy_from_slice(&(20 + payload.len() as u16).to_be_bytes());
    header[12..16].copy_from_slice(&source);
    header[16..].copy_from_slice(&destination);
    let sum = checksum(&[&header]);
    header[10..12].copy_from_slice(&sum);
    let hardware = if destination == [255; 4] { [255; 6] } else { OWN_HARDWARE };
    [&hardware[..], &PEER_HARDWARE, &[8, 0], &header, payload].concat()
}

/// The parts of a transport's checksum that come from the packet around it.
fn addresses(source: [u8; 4], destination: [u8; 4], protocol: u8, length: usize) -> [u8; 12] {
    let mut bytes = [0; 12];
    bytes[..4].copy_from_slice(&source);
    bytes[4..8].copy_from_slice(&destination);
    bytes[9] = protocol;
    bytes[10..].copy_from_slice(&(length as u16).to_be_bytes());
    bytes
}

pub fn udp_frame(from: ([u8; 4], u16), to: ([u8; 4], u16), data: &[u8]) -> Vec<u8> {
    let length = 8 + data.len();
    let mut header = [0; 8];
    header[..2].copy_from_slice(&from.1.to_be_bytes());
    header[2..4].copy_from_slice(&to.1.to_be_bytes());
    header[4..6].copy_from_slice(&(length as u16).to_be_bytes());
    let sum = checksum(&[&addresses(from.0, to.0, 17, length), &header, data]);
    header[6..].copy_from_slice(&sum);
    ipv4_frame(from.0, to.0, 17, &[&header, data].concat())
}

pub fn arp_frame(operation: u8, sender: [u8; 4], target: [u8; 4]) -> Vec<u8> {
    let (frame_target, target_hardware) =
        if operation == 1 { ([255; 6], [0; 6]) } else { (OWN_HARDWARE, OWN_HARDWARE) };
    let start = [8, 6, 0, 1, 8, 0, 6, 4, 0, operation];
    let sender = [&PEER_HARDWARE[..], &sender].concat();
    [&frame_target, &PEER_HARDWARE, &start[..], &sender, &target_hardware, &target].concat()
}

/// A datagram that the stack has sent.
#[derive(Debug, PartialEq, Eq)]
pub struct Datagram {
    pub hardware: [u8; 6],
    pub from: ([u8; 4], u16),
    pub to: ([u8; 4], u16),
    pub data: Vec<u8>,
}

pub fn read_udp(frame: &[u8]) -> Option<Datagram> {
    if frame[12..14] != [8, 0] || frame[23] != 17 {
        return None;
    }
    let part = |at: usize| <[u8; 4]>::try_from(&frame[at..at + 4]).unwrap();
    let port = |at: usize| u16::from_be_bytes([frame[at], frame[at + 1]]);
    let (source, destination) = (part(26), part(30));
    let length = frame.len() - 34;
    assert_eq!(checksum(&[&frame[14..34]]), [0, 0]);
    assert_eq!(checksum(&[&addresses(source, destination, 17, length), &frame[34..]]), [0, 0]);
    assert_eq!(usize::from(port(38)), length);
    Some(Datagram {
        hardware: frame[..6].try_into().unwrap(),
        from: (source, port(34)),
        to: (destination, port(36)),
        data: frame[42..].to_vec(),
    })
}

/// All frames that the stack wants to send at this moment.
pub fn sent_frames(stack: &mut Stack, now: Duration) -> Vec<Vec<u8>> {
    let mut frames = Vec::new();
    let mut frame = [0; LARGEST_FRAME];
    loop {
        while let Some(length) = stack.next_frame(now, &mut frame) {
            frames.push(frame[..length].to_vec());
        }
        if !stack.deliver_loopback(now) {
            break;
        }
    }
    assert!(stack.next_deadline(now).is_none_or(|deadline| deadline > now), "too early");
    frames
}

pub const FIN: u8 = 1;
pub const SYN: u8 = 2;
pub const RST: u8 = 4;
pub const ACK: u8 = 16;

/// A segment without the options of the one that opens a connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    pub flags: u8,
    pub sequence: u32,
    pub acknowledgement: u32,
    pub window: u16,
    pub options: Vec<u8>,
    pub data: Vec<u8>,
}

pub fn tcp_frame(from: ([u8; 4], u16), to: ([u8; 4], u16), segment: &Segment) -> Vec<u8> {
    let start = 20 + segment.options.len();
    let mut header = [0; 20];
    header[..2].copy_from_slice(&from.1.to_be_bytes());
    header[2..4].copy_from_slice(&to.1.to_be_bytes());
    header[4..8].copy_from_slice(&segment.sequence.to_be_bytes());
    header[8..12].copy_from_slice(&segment.acknowledgement.to_be_bytes());
    header[12] = (start * 4) as u8;
    header[13] = segment.flags;
    header[14..16].copy_from_slice(&segment.window.to_be_bytes());
    let rest = [&segment.options[..], &segment.data].concat();
    let addresses = addresses(from.0, to.0, 6, 20 + rest.len());
    let sum = checksum(&[&addresses, &header, &rest]);
    header[16..18].copy_from_slice(&sum);
    ipv4_frame(from.0, to.0, 6, &[&header[..], &rest].concat())
}

/// A segment that the stack has sent, with its ports.
pub fn read_tcp(frame: &[u8]) -> Option<((u16, u16), Segment)> {
    if frame[12..14] != [8, 0] || frame[23] != 6 {
        return None;
    }
    let part = |at: usize| <[u8; 4]>::try_from(&frame[at..at + 4]).unwrap();
    let pair = |at: usize| u16::from_be_bytes([frame[at], frame[at + 1]]);
    let addresses = addresses(part(26), part(30), 6, frame.len() - 34);
    assert_eq!(checksum(&[&frame[14..34]]), [0, 0]);
    assert_eq!(checksum(&[&addresses, &frame[34..]]), [0, 0]);
    let start = 34 + usize::from(frame[46] >> 4) * 4;
    let segment = Segment {
        flags: frame[47],
        sequence: u32::from_be_bytes(part(38)),
        acknowledgement: u32::from_be_bytes(part(42)),
        window: pair(48),
        options: frame[54..start].to_vec(),
        data: frame[start..].to_vec(),
    };
    Some(((pair(34), pair(36)), segment))
}

/// Makes the checksums of a frame right again, as far as it still has the fields for that.
pub fn repair(frame: &mut [u8]) {
    let Some(packet) = frame.get_mut(14..) else { return };
    let start = usize::from(packet.first().copied().unwrap_or(0) & 0xf) * 4;
    if start < 20 || packet.len() < start {
        return;
    }
    packet[10..12].fill(0);
    let sum = checksum(&[&packet[..start]]);
    packet[10..12].copy_from_slice(&sum);
    let end = packet.len().min(usize::from(u16::from_be_bytes([packet[2], packet[3]])));
    let (header, payload) = packet.split_at_mut(start);
    let length = end.saturating_sub(start);
    let place = match header[9] {
        1 => 2,
        6 => 16,
        17 => 6,
        _ => return,
    };
    let Some(payload) = payload.get_mut(..length).filter(|payload| payload.len() > place + 1)
    else {
        return;
    };
    let part = |at: usize| <[u8; 4]>::try_from(&header[at..at + 4]).unwrap();
    let addresses = addresses(part(12), part(16), header[9], length);
    let around: &[u8] = if header[9] == 1 { &[] } else { &addresses };
    payload[place..place + 2].fill(0);
    let sum = checksum(&[around, payload]);
    payload[place..place + 2].copy_from_slice(&sum);
}
