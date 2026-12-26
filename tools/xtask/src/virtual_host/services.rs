//! A server for DHCP and DNS, written by hand.

use super::frames::{self, Address, BROADCAST, Datagram, HARDWARE_BROADCAST, Way};
use super::{GUEST, HOST};

pub const SERVED_NAME: &str = "files.marrow.test";
const TRUE_NAME: &str = "store.marrow.test";
const DHCP_SERVER: u16 = 67;
const DHCP_CLIENT: u16 = 68;
pub const DNS_SERVER: u16 = 53;

pub const DISCOVER: u8 = 1;
pub const OFFER: u8 = 2;
pub const REQUEST: u8 = 3;
pub const ACKNOWLEDGE: u8 = 5;
pub const REFUSE: u8 = 6;
/// Where the options of a message start.
const OPTIONS: usize = 240;
const COOKIE: [u8; 4] = [99, 130, 83, 99];
const DEFAULT_LEASE_SECONDS: u32 = 3600;

pub struct Services {
    pub lease_seconds: u32,
    /// The DHCP server hears nothing and says nothing.
    pub is_dhcp_silent: bool,
    /// The kinds of the messages from the DHCP client.
    pub dhcp_messages: Vec<u8>,
}

impl Services {
    pub fn new() -> Self {
        let lease_seconds = DEFAULT_LEASE_SECONDS;
        Self { lease_seconds, is_dhcp_silent: false, dhcp_messages: Vec::new() }
    }

    /// `None` if the datagram isn't for these services or gets no answer.
    pub fn answer(&mut self, way: Way, datagram: &Datagram) -> Option<Vec<u8>> {
        match datagram.to.1 {
            DHCP_SERVER => self.answer_client(way, &datagram.data),
            DNS_SERVER => {
                let data = dns_response(&datagram.data, HOST)?;
                Some(frames::udp(way, datagram.to, datagram.from, &data))
            }
            _ => None,
        }
    }

    fn answer_client(&mut self, way: Way, message: &[u8]) -> Option<Vec<u8>> {
        if self.is_dhcp_silent {
            return None;
        }
        let kind = *option(message, 53)?.first()?;
        self.dhcp_messages.push(kind);
        let answer = match kind {
            DISCOVER => OFFER,
            REQUEST => ACKNOWLEDGE,
            _ => return None,
        };
        Some(dhcp_answer(way, message, answer, self.lease_seconds))
    }
}

fn option(message: &[u8], wanted: u8) -> Option<&[u8]> {
    let mut rest = message.get(OPTIONS..)?;
    loop {
        let (&[kind, length], value) = rest.split_first_chunk()?;
        let (value, next) = value.split_at_checked(length.into())?;
        if kind == wanted {
            return Some(value);
        }
        rest = next;
    }
}

/// Gives the guest its address, or whatever `kind` says.
pub fn dhcp_answer(way: Way, message: &[u8], kind: u8, lease_seconds: u32) -> Vec<u8> {
    let mut data = vec![0; OPTIONS];
    data[..4].copy_from_slice(&[2, 1, 6, 0]);
    data[4..8].copy_from_slice(&message[4..8]);
    data[16..20].copy_from_slice(&GUEST);
    data[28..34].copy_from_slice(&message[28..34]);
    data[236..].copy_from_slice(&COOKIE);
    data.extend([&[53, 1, kind, 54, 4][..], &HOST].concat());
    if kind != REFUSE {
        data.extend([1, 4, 255, 255, 255, 0, 51, 4]);
        data.extend(lease_seconds.to_be_bytes());
        data.extend([&[3, 4][..], &HOST, &[6, 4], &HOST].concat());
    }
    data.push(255);
    // A client that asks for it by a flag can't receive anything else yet.
    let (to, hardware) =
        if message[10] & 0x80 != 0 { (BROADCAST, HARDWARE_BROADCAST) } else { (GUEST, way.to) };
    let way = Way { to: hardware, ..way };
    frames::udp(way, (HOST, DHCP_SERVER), (to, DHCP_CLIENT), &data)
}

/// A name as messages have it.
pub fn encode_name(name: &str) -> Vec<u8> {
    let mut bytes: Vec<u8> = name
        .split('.')
        .flat_map(|label| [&[label.len() as u8], label.as_bytes()].concat())
        .collect();
    bytes.push(0);
    bytes
}

/// Knows [`SERVED_NAME`], which is an alias. Any other name doesn't exist.
pub fn dns_response(question: &[u8], address: Address) -> Option<Vec<u8>> {
    /// Leads to the name in the question.
    const QUESTION_NAME: [u8; 2] = [0xc0, 12];
    const LIFETIME: [u8; 4] = [0, 0, 0, 60];
    const NO_SUCH_NAME: u8 = 3;
    let name = question.get(12..question.len().checked_sub(4)?)?;
    let is_known = name.eq_ignore_ascii_case(&encode_name(SERVED_NAME));
    let mut data = question.to_vec();
    data[2] |= 0x80;
    data[3] = 0x80 | if is_known { 0 } else { NO_SUCH_NAME };
    if is_known {
        data[7] = 2;
        let target = encode_name(TRUE_NAME);
        let length = [0, target.len() as u8];
        data.extend([&QUESTION_NAME[..], &[0, 5, 0, 1], &LIFETIME, &length, &target].concat());
        data.extend([&target[..], &[0, 1, 0, 1], &LIFETIME, &[0, 4], &address].concat());
    }
    Some(data)
}
