//! Messages of ICMP (RFC 792).

use crate::checksum::Checksum;
use crate::ipv4::{self, Packet};
use crate::wire::read_u16;

pub(crate) const HEADER_BYTES: usize = 8;
/// What an error quotes of a packet after its header. All senders find theirs with it.
pub(crate) const QUOTED_PAYLOAD: usize = 8;
pub(crate) const ERRORS_PER_SECOND: u32 = 50;

const ECHO_REPLY: u8 = 0;
const UNREACHABLE: u8 = 3;
const ECHO_REQUEST: u8 = 8;
const TIME_EXCEEDED: u8 = 11;

const PROTOCOL_CODE: u8 = 2;
const PORT_CODE: u8 = 3;
const TOO_BIG_CODE: u8 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Direction {
    Request,
    Reply,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    /// The machine is there, but nothing on it takes the packet.
    Refused,
    Unreachable,
}

pub(crate) enum Message<'a> {
    Echo {
        direction: Direction,
        identifier: u16,
        sequence: u16,
        data: &'a [u8],
    },
    Error {
        failure: Failure,
        quoted: Packet<'a>,
    },
    /// A message with nothing in it for this stack.
    Other,
}

/// `None` if the message is malformed.
pub(crate) fn parse(bytes: &[u8]) -> Option<Message<'_>> {
    let data = bytes.get(HEADER_BYTES..)?;
    if Checksum::default().add(bytes).finish() != 0 {
        return None;
    }
    let [kind, code] = *bytes.first_chunk()?;
    let echo = |direction| {
        Some(Message::Echo {
            direction,
            identifier: read_u16(bytes, 4)?,
            sequence: read_u16(bytes, 6)?,
            data,
        })
    };
    let failure = match (kind, code) {
        (ECHO_REQUEST, 0) => return echo(Direction::Request),
        (ECHO_REPLY, 0) => return echo(Direction::Reply),
        (UNREACHABLE, TOO_BIG_CODE) => return Some(Message::Other),
        (UNREACHABLE, PROTOCOL_CODE | PORT_CODE) => Failure::Refused,
        (UNREACHABLE | TIME_EXCEEDED, _) => Failure::Unreachable,
        _ => return Some(Message::Other),
    };
    Some(Message::Error { failure, quoted: ipv4::parse_quoted(data)? })
}

/// The header of an echo message whose data is there already.
pub(crate) fn echo_header(
    direction: Direction,
    identifier: u16,
    sequence: u16,
    data: &[u8],
) -> [u8; HEADER_BYTES] {
    let kind = match direction {
        Direction::Request => ECHO_REQUEST,
        Direction::Reply => ECHO_REPLY,
    };
    let [id_high, id_low] = identifier.to_be_bytes();
    let [sequence_high, sequence_low] = sequence.to_be_bytes();
    with_checksum([kind, 0, 0, 0, id_high, id_low, sequence_high, sequence_low], data)
}

pub(crate) fn port_unreachable_header(quoted: &[u8]) -> [u8; HEADER_BYTES] {
    with_checksum([UNREACHABLE, PORT_CODE, 0, 0, 0, 0, 0, 0], quoted)
}

fn with_checksum(mut header: [u8; HEADER_BYTES], data: &[u8]) -> [u8; HEADER_BYTES] {
    let checksum = Checksum::default().add(&header).add(data).finish();
    header[2..4].copy_from_slice(&checksum.to_be_bytes());
    header
}
