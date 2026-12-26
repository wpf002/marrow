//! The format of segments (RFC 9293, section 3.1).

use abi::{Address, SocketAddress};

use super::sequence::Sequence;
use crate::checksum::Checksum;
use crate::ipv4;
use crate::wire::{read_u16, read_u32};

pub(crate) const HEADER_BYTES: usize = 20;
const SIZE_OPTION_BYTES: usize = 4;
/// Data in a segment that fills a packet.
pub(crate) const LARGEST_SEGMENT: usize = ipv4::LARGEST_PACKET - ipv4::HEADER_BYTES - HEADER_BYTES;

const FINISH: u8 = 1;
const SYNCHRONIZE: u8 = 2;
const RESET: u8 = 4;
const PUSH: u8 = 8;
const ACKNOWLEDGE: u8 = 16;

const END_OPTION: u8 = 0;
const PADDING_OPTION: u8 = 1;
const SIZE_OPTION: u8 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Header {
    pub source_port: u16,
    pub destination_port: u16,
    pub sequence: Sequence,
    /// `None` without the flag that makes the field count.
    pub acknowledgement: Option<Sequence>,
    pub synchronizes: bool,
    pub finishes: bool,
    pub resets: bool,
    pub pushes: bool,
    pub window: u16,
    /// The option with the largest segment that the sender takes.
    pub largest_segment: Option<u16>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Segment<'a> {
    pub header: Header,
    pub payload: &'a [u8],
}

impl Segment<'_> {
    /// How many sequence numbers it takes up.
    pub fn length(&self) -> u32 {
        self.payload.len() as u32
            + u32::from(self.header.synchronizes)
            + u32::from(self.header.finishes)
    }
}

/// `None` if the segment is malformed.
pub(crate) fn parse(bytes: &[u8], source: Address, destination: Address) -> Option<Segment<'_>> {
    let sum = Checksum::of_addresses(source, destination, ipv4::TCP, bytes.len()).add(bytes);
    let header_length = usize::from(*bytes.get(12)? >> 4) * 4;
    let options = bytes.get(HEADER_BYTES..header_length)?;
    if sum.finish() != 0 {
        return None;
    }
    let flags = *bytes.get(13)?;
    let acknowledgement = Sequence(read_u32(bytes, 8)?);
    let header = Header {
        source_port: read_u16(bytes, 0)?,
        destination_port: read_u16(bytes, 2)?,
        sequence: Sequence(read_u32(bytes, 4)?),
        acknowledgement: (flags & ACKNOWLEDGE != 0).then_some(acknowledgement),
        synchronizes: flags & SYNCHRONIZE != 0,
        finishes: flags & FINISH != 0,
        resets: flags & RESET != 0,
        pushes: flags & PUSH != 0,
        window: read_u16(bytes, 14)?,
        largest_segment: find_largest_segment(options),
    };
    Some(Segment { header, payload: bytes.get(header_length..)? })
}

/// Options that make no sense end the search, as if there were no more.
fn find_largest_segment(mut options: &[u8]) -> Option<u16> {
    loop {
        match *options {
            [PADDING_OPTION, ref rest @ ..] => options = rest,
            [SIZE_OPTION, 4, high, low, ..] => return Some(u16::from_be_bytes([high, low])),
            [END_OPTION, ..] | [] | [_] => return None,
            [_, length, ..] if length < 2 => return None,
            [_, length, ..] => options = options.get(usize::from(length)..)?,
        }
    }
}

/// Writes a segment with `length` bytes of data, which `fill` writes. Gives the bytes in total, or
/// `None` if `target` is too short.
pub(crate) fn build(
    header: &Header,
    (source, destination): (Address, Address),
    target: &mut [u8],
    length: usize,
    fill: impl FnOnce(&mut [u8]),
) -> Option<usize> {
    let options = if header.largest_segment.is_some() { SIZE_OPTION_BYTES } else { 0 };
    let start = HEADER_BYTES + options;
    let bytes = target.get_mut(..start + length)?;
    bytes[..start].fill(0);
    bytes[..2].copy_from_slice(&header.source_port.to_be_bytes());
    bytes[2..4].copy_from_slice(&header.destination_port.to_be_bytes());
    bytes[4..8].copy_from_slice(&header.sequence.0.to_be_bytes());
    let acknowledgement = header.acknowledgement.unwrap_or_default();
    bytes[8..12].copy_from_slice(&acknowledgement.0.to_be_bytes());
    bytes[12] = ((start / 4) as u8) << 4;
    let flags = [
        (header.finishes, FINISH),
        (header.synchronizes, SYNCHRONIZE),
        (header.resets, RESET),
        (header.pushes, PUSH),
        (header.acknowledgement.is_some(), ACKNOWLEDGE),
    ];
    bytes[13] = flags.into_iter().filter(|(is_set, _)| *is_set).map(|(_, flag)| flag).sum();
    bytes[14..16].copy_from_slice(&header.window.to_be_bytes());
    if let Some(size) = header.largest_segment {
        bytes[HEADER_BYTES..HEADER_BYTES + 2]
            .copy_from_slice(&[SIZE_OPTION, SIZE_OPTION_BYTES as u8]);
        bytes[HEADER_BYTES + 2..start].copy_from_slice(&size.to_be_bytes());
    }
    fill(&mut bytes[start..]);
    let sum = Checksum::of_addresses(source, destination, ipv4::TCP, bytes.len()).add(bytes);
    bytes[16..18].copy_from_slice(&sum.finish().to_be_bytes());
    Some(start + length)
}

/// What says that a segment belongs to nothing here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Reset {
    pub local: SocketAddress,
    pub peer: SocketAddress,
    pub sequence: Sequence,
    pub acknowledgement: Option<Sequence>,
}

impl Reset {
    /// `None` for a reset, which is never answered.
    pub fn answer(
        segment: &Segment<'_>,
        local: SocketAddress,
        peer: SocketAddress,
    ) -> Option<Self> {
        let header = &segment.header;
        if header.resets {
            return None;
        }
        let end = header.sequence.after(segment.length());
        Some(match header.acknowledgement {
            Some(sequence) => Self { local, peer, sequence, acknowledgement: None },
            None => Self { local, peer, sequence: Sequence(0), acknowledgement: Some(end) },
        })
    }

    pub fn to_bytes(self) -> [u8; HEADER_BYTES] {
        let header = Header {
            source_port: self.local.port,
            destination_port: self.peer.port,
            sequence: self.sequence,
            acknowledgement: self.acknowledgement,
            resets: true,
            ..Header::default()
        };
        let mut bytes = [0; HEADER_BYTES];
        // A header without options has room for itself.
        let _ = build(&header, (self.local.address, self.peer.address), &mut bytes, 0, |_| {});
        bytes
    }
}
