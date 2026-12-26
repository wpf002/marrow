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
