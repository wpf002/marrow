//! The format of DHCP messages (RFC 2131 and RFC 2132).

use abi::{Address, NAME_SERVERS};

use crate::ethernet::HardwareAddress;
use crate::ipv4::Network;
use crate::wire::{UNSPECIFIED, Writer, is_host, read, read_u16, read_u32};

/// Some servers and relays drop shorter messages.
pub(crate) const MESSAGE_BYTES: usize = 300;

const TO_SERVER: u8 = 1;
const TO_CLIENT: u8 = 2;
/// Ethernet, with addresses of 6 bytes.
const HARDWARE: [u8; 2] = [1, 6];
const BROADCAST_FLAG: u16 = 0x8000;
const SERVER_NAME: core::ops::Range<usize> = 44..108;
const FILE: core::ops::Range<usize> = 108..236;
const COOKIE_AT: usize = 236;
const COOKIE: [u8; 4] = [99, 130, 83, 99];
const OPTIONS_AT: usize = 240;

const PADDING: u8 = 0;
const END: u8 = 255;
const MASK: u8 = 1;
const ROUTER: u8 = 3;
const NAME_SERVER: u8 = 6;
const REQUESTED_ADDRESS: u8 = 50;
const LEASE_TIME: u8 = 51;
const OVERLOAD: u8 = 52;
const KIND: u8 = 53;
const SERVER: u8 = 54;
const PARAMETERS: u8 = 55;
const RENEWAL_TIME: u8 = 58;
const REBINDING_TIME: u8 = 59;

const SHORTEST_LEASE: u32 = 60;
const SHORTEST_RENEWAL: u32 = SHORTEST_LEASE / 2;
/// Stands for a lease without an end.
const NO_END: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Discover = 1,
    Offer = 2,
    Request = 3,
    Decline = 4,
    Acknowledge = 5,
    Refuse = 6,
}

/// A message to a server.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Request {
    pub kind: Kind,
    pub transaction: u32,
    /// The address that the card has, which the server can answer to.
    pub current: Option<Address>,
    pub requested: Option<Address>,
    pub server: Option<Address>,
}

impl Request {
    /// `None` if `target` is shorter than [`MESSAGE_BYTES`].
    pub fn write(&self, hardware: HardwareAddress, target: &mut [u8]) -> Option<()> {
        let message = target.get_mut(..MESSAGE_BYTES)?;
        message.fill(0);
        message.get_mut(COOKIE_AT..OPTIONS_AT)?.copy_from_slice(&COOKIE);
        let (fields, options) = message.split_at_mut(OPTIONS_AT);
        let mut writer = Writer::new(fields);
        writer.put(&[TO_SERVER, HARDWARE[0], HARDWARE[1], 0]);
        writer.put_u32(self.transaction);
        writer.put_u16(0);
        writer.put_u16(if self.current.is_none() { BROADCAST_FLAG } else { 0 });
        writer.put(&self.current.unwrap_or(UNSPECIFIED));
        writer.put(&[0; 12]);
        writer.put(&hardware);
        writer.finish()?;
        let mut writer = Writer::new(options);
        writer.put(&[KIND, 1, self.kind as u8]);
        for (option, address) in [(REQUESTED_ADDRESS, self.requested), (SERVER, self.server)] {
            if let Some(address) = address {
                writer.put(&[option, address.len() as u8]);
                writer.put(&address);
            }
        }
        if self.kind != Kind::Decline {
            let wanted = [MASK, ROUTER, NAME_SERVER, LEASE_TIME, RENEWAL_TIME, REBINDING_TIME];
            writer.put(&[PARAMETERS, wanted.len() as u8]);
            writer.put(&wanted);
        }
        writer.put(&[END]);
        writer.finish().map(|_| ())
    }
}

/// What a server grants, with times in seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Grant {
    pub network: Network,
    pub gateway: Option<Address>,
    pub name_servers: [Address; NAME_SERVERS],
    /// `None` if the lease has no end.
    pub times: Option<Times>,
}

/// When something happens, counted from the request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Times {
    pub renewal: u32,
    pub rebinding: u32,
    pub end: u32,
}

/// A message from a server.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Reply {
    pub kind: Kind,
    pub transaction: u32,
    pub hardware: HardwareAddress,
    pub server: Address,
    /// `None` if the message has none that can be used.
    pub grant: Option<Grant>,
}

impl Reply {
    pub fn parse(message: &[u8]) -> Option<Self> {
        let [operation, hardware_kind, hardware_length] = read(message, 0)?;
        if operation != TO_CLIENT
            || [hardware_kind, hardware_length] != HARDWARE
            || read(message, COOKIE_AT)? != COOKIE
        {
            return None;
        }
        let options = Options::find(message)?;
        let kind = match options.single(KIND)? {
            [2] => Kind::Offer,
            [5] => Kind::Acknowledge,
            [6] => Kind::Refuse,
            _ => return None,
        };
        Some(Self {
            kind,
            transaction: read_u32(message, 4)?,
            hardware: read(message, 28)?,
            server: options.single(SERVER).filter(|address| is_host(*address))?,
            grant: read_grant(read(message, 16)?, &options),
        })
    }
}

fn read_grant(address: Address, options: &Options<'_>) -> Option<Grant> {
    let mask = u32::from_be_bytes(options.single(MASK)?);
    let prefix_length = mask.leading_ones();
    let is_mask = mask.count_ones() == prefix_length && (1..=30).contains(&prefix_length);
    let network = Network { address, prefix_length };
    if !is_mask || !is_host(address) || !network.has_place_for(address) {
        return None;
    }
    let gateway = options.addresses(ROUTER).next();
    let gateway = gateway.filter(|gateway| network.has_place_for(*gateway) && *gateway != address);
    let mut name_servers = [UNSPECIFIED; NAME_SERVERS];
    let servers = options.addresses(NAME_SERVER);
    let usable = servers.filter(|server| is_host(*server) && !network.is_broadcast(*server));
    for (place, server) in name_servers.iter_mut().zip(usable) {
        *place = server;
    }
    let number = |option| options.single(option).map(u32::from_be_bytes);
    let end = number(LEASE_TIME)?;
    if end < SHORTEST_LEASE {
        return None;
    }
    let default = (end / 2, end - end / 8);
    let (renewal, rebinding) = number(RENEWAL_TIME)
        .zip(number(REBINDING_TIME))
        .filter(|(renewal, rebinding)| {
            (SHORTEST_RENEWAL..*rebinding).contains(renewal) && *rebinding < end
        })
        .unwrap_or(default);
    let times = (end != NO_END).then_some(Times { renewal, rebinding, end });
    Some(Grant { network, gateway, name_servers, times })
}

/// The parts of a message that hold options.
struct Options<'a> {
    parts: [&'a [u8]; 3],
}

impl<'a> Options<'a> {
    fn find(message: &'a [u8]) -> Option<Self> {
        let main = Self { parts: [message.get(OPTIONS_AT..)?, &[], &[]] };
        let [overload] = main.single(OVERLOAD).unwrap_or([0]);
        let part = |bit: u8, range| {
            if overload & bit != 0 { message.get(range) } else { None }.unwrap_or_default()
        };
        let [options, ..] = main.parts;
        Some(Self { parts: [options, part(1, FILE), part(2, SERVER_NAME)] })
    }

    /// The first option with this number. What reaches past the end of its part isn't one.
    fn get(&self, wanted: u8) -> Option<&'a [u8]> {
        self.parts.iter().find_map(|part| {
            let mut rest = *part;
            loop {
                rest = match *rest {
                    [PADDING, ref rest @ ..] => rest,
                    [END, ..] | [] | [_] => return None,
                    [option, length, ref rest @ ..] => {
                        let (value, rest) = rest.split_at_checked(usize::from(length))?;
                        if option == wanted {
                            return Some(value);
                        }
                        rest
                    }
                };
            }
        })
    }

    /// An option that must have exactly this many bytes.
    fn single<const SIZE: usize>(&self, wanted: u8) -> Option<[u8; SIZE]> {
        self.get(wanted)?.try_into().ok()
    }

    fn addresses(&self, wanted: u8) -> impl Iterator<Item = Address> + use<'a> {
        let (addresses, _) = self.get(wanted).unwrap_or_default().as_chunks();
        addresses.iter().copied()
    }
}

pub(crate) const CLIENT_PORT: u16 = 68;
pub(crate) const SERVER_PORT: u16 = 67;

/// Whether a datagram goes from a server to a client.
pub(crate) fn is_reply(datagram: &[u8]) -> bool {
    read_u16(datagram, 0) == Some(SERVER_PORT) && read_u16(datagram, 2) == Some(CLIENT_PORT)
}
