//! Finds the hardware addresses of machines on the same network (RFC 826).

use alloc::vec::Vec;
use core::time::Duration;

use abi::Address;

use crate::ethernet::{self, HardwareAddress};
use crate::wire::{UNSPECIFIED, read, read_u16};

pub(crate) const PACKET_BYTES: usize = 28;
pub(crate) const ENTRIES: usize = 32;
/// Requests of other machines that wait for the reply.
const WAITING_REPLIES: usize = 8;

const LIFETIME: Duration = Duration::from_secs(5 * 60);
const REFRESH_AFTER: Duration = Duration::from_secs(4 * 60);
const REQUEST_INTERVAL: Duration = Duration::from_secs(1);
const REQUESTS: u32 = 3;
const FAILURE_TIME: Duration = Duration::from_secs(5);
/// How long an entry stays after its last use, even if another address needs the place. Whoever
/// waits for the address hears of the result in that time.
const PROTECTED_TIME: Duration = Duration::from_secs(1);

/// Ethernet and IPv4, with addresses of 6 and 4 bytes.
const FORMAT: [u8; 6] = [0, 1, 8, 0, 6, 4];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Operation {
    Request = 1,
    Reply = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Packet {
    pub operation: Operation,
    pub sender_hardware: HardwareAddress,
    pub sender: Address,
    pub target_hardware: HardwareAddress,
    pub target: Address,
}

impl Packet {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if read(bytes, 0)? != FORMAT {
            return None;
        }
        Some(Self {
            operation: match read_u16(bytes, 6)? {
                1 => Operation::Request,
                2 => Operation::Reply,
                _ => return None,
            },
            sender_hardware: read(bytes, 8)?,
            sender: read(bytes, 14)?,
            target_hardware: read(bytes, 18)?,
            target: read(bytes, 24)?,
        })
    }

    pub fn to_bytes(self) -> [u8; PACKET_BYTES] {
        let mut bytes = [0; PACKET_BYTES];
        bytes[..6].copy_from_slice(&FORMAT);
        bytes[6..8].copy_from_slice(&(self.operation as u16).to_be_bytes());
        bytes[8..14].copy_from_slice(&self.sender_hardware);
        bytes[14..18].copy_from_slice(&self.sender);
        bytes[18..24].copy_from_slice(&self.target_hardware);
        bytes[24..].copy_from_slice(&self.target);
        bytes
    }

    pub fn request(hardware: HardwareAddress, sender: Address, target: Address) -> Self {
        Self {
            operation: Operation::Request,
            sender_hardware: hardware,
            sender,
            target_hardware: [0; 6],
            target,
        }
    }
}

/// The requests for one address, sent and to come.
#[derive(Clone, Copy, Debug)]
struct Asking {
    sent: u32,
    /// When the next request is due, or after the last one, when to give up.
    next: Duration,
}

impl Asking {
    const fn from(now: Duration) -> Self {
        Self { sent: 0, next: now }
    }

    /// A reply counts only while a request is out.
    fn expects_reply(self, now: Duration) -> bool {
        self.sent > 0 && now < self.next + REQUEST_INTERVAL
    }
}

#[derive(Clone, Copy, Debug)]
enum State {
    Resolving(Asking),
    Resolved { hardware: HardwareAddress, since: Duration, refresh: Option<Asking> },
    Failed { until: Duration },
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    address: Address,
    state: State,
    used: Duration,
}

impl Entry {
    /// When another address may take the place. `None` while this one is being asked for.
    fn protected_until(&self) -> Option<Duration> {
        let is_resolving = matches!(self.state, State::Resolving(_));
        (!is_resolving).then_some(self.used + PROTECTED_TIME)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lookup {
    Found(HardwareAddress),
    /// The answer isn't here yet, or there is no place to ask for one.
    Waiting,
    Failed,
    /// [`Resolver::begin`] can ask for this address.
    Unknown,
}

pub(crate) struct Resolver {
    entries: Vec<Entry>,
    replies: Vec<Packet>,
    /// An address of which the card wants to know whether another machine has it.
    probe: Option<Address>,
}

impl Resolver {
    pub fn new() -> Self {
        Self {
            entries: Vec::with_capacity(ENTRIES),
            replies: Vec::with_capacity(WAITING_REPLIES),
            probe: None,
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.replies.clear();
        self.probe = None;
    }

    /// Asks once for an address that the card wants to use. The caller looks at the replies.
    pub fn probe(&mut self, address: Address) {
        self.probe = Some(address);
    }

    pub fn peek(&self, address: Address, now: Duration) -> Lookup {
        match self.entries.iter().find(|entry| entry.address == address).map(|entry| entry.state) {
            Some(State::Resolving(_)) => Lookup::Waiting,
            Some(State::Resolved { hardware, since, .. }) if now < since + LIFETIME => {
                Lookup::Found(hardware)
            }
            Some(State::Failed { until }) if now < until => Lookup::Failed,
            // An entry that has run out makes room for its successor.
            Some(_) => Lookup::Unknown,
            None if self.entries.len() < ENTRIES || self.replaceable(now).is_some() => {
                Lookup::Unknown
            }
            None => Lookup::Waiting,
        }
    }

    /// The entry that was in use least recently, if one may go. Addresses that are being asked for
    /// stay. If they made room for each other, none of the requests would ever come to an end.
    fn replaceable(&self, now: Duration) -> Option<usize> {
        let entries = self.entries.iter().enumerate();
        entries
            .filter(|(_, entry)| entry.protected_until().is_some_and(|until| until <= now))
            .min_by_key(|(_, entry)| entry.used)
            .map(|(index, _)| index)
    }

    /// When [`Self::look_up`] has something new to say about the address. `None` if that depends
    /// on a request that is out.
    pub fn next_news(&self, address: Address, now: Duration) -> Option<Duration> {
        if self.peek(address, now) != Lookup::Waiting {
            return Some(now);
        }
        if self.entries.iter().any(|entry| entry.address == address) {
            return None;
        }
        self.entries.iter().filter_map(Entry::protected_until).min()
    }

    /// Counts as a use of the entry, and asks again if the address has been known for long.
    pub fn look_up(&mut self, address: Address, now: Duration) -> Lookup {
        let found = self.peek(address, now);
        if found == Lookup::Unknown {
            return found;
        }
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.address == address) {
            entry.used = now;
            if let State::Resolved { since, refresh: refresh @ None, .. } = &mut entry.state
                && now >= *since + REFRESH_AFTER
            {
                *refresh = Some(Asking::from(now));
            }
        }
        found
    }

    /// Starts to ask for an address that is `Unknown`.
    pub fn begin(&mut self, address: Address, now: Duration) {
        self.entries.retain(|entry| entry.address != address);
        if self.entries.len() >= ENTRIES {
            let Some(oldest) = self.replaceable(now) else { return };
            self.entries.swap_remove(oldest);
        }
        let state = State::Resolving(Asking::from(now));
        self.entries.push(Entry { address, state, used: now });
    }

    /// Whether the reply was one to a request of this stack.
    pub fn receive_reply(&mut self, packet: &Packet, now: Duration) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.address == packet.sender)
        else {
            return false;
        };
        let (State::Resolving(asking) | State::Resolved { refresh: Some(asking), .. }) =
            entry.state
        else {
            return false;
        };
        let is_expected = asking.expects_reply(now) && ethernet::is_single(packet.sender_hardware);
        if is_expected {
            entry.state =
                State::Resolved { hardware: packet.sender_hardware, since: now, refresh: None };
        }
        is_expected
    }

    /// Whether there was room for the reply. A machine that asks twice gets one.
    pub fn answer(&mut self, request: &Packet, hardware: HardwareAddress) -> bool {
        let reply = Packet {
            operation: Operation::Reply,
            sender_hardware: hardware,
            sender: request.target,
            target_hardware: request.sender_hardware,
            target: request.sender,
        };
        if self.replies.contains(&reply) {
            return true;
        }
        let has_room = self.replies.len() < WAITING_REPLIES;
        if has_room {
            self.replies.push(reply);
        }
        has_room
    }

    /// Ends what has waited for too long.
    pub fn run_timers(&mut self, now: Duration) {
        for entry in &mut self.entries {
            match &mut entry.state {
                State::Resolving(asking) if asking.sent >= REQUESTS && now >= asking.next => {
                    entry.state = State::Failed { until: now + FAILURE_TIME };
                    entry.used = now;
                }
                // The next packet to this address starts again.
                State::Resolved { refresh, .. }
                    if refresh
                        .is_some_and(|asking| asking.sent >= REQUESTS && now >= asking.next) =>
                {
                    *refresh = None;
                }
                _ => {}
            }
        }
    }

    /// The next request or reply to send, with the hardware address that it goes to.
    pub fn next_packet(
        &mut self,
        hardware: HardwareAddress,
        own: Option<Address>,
        now: Duration,
    ) -> Option<(HardwareAddress, Packet)> {
        if let Some(address) = self.probe.take() {
            return Some((ethernet::BROADCAST, Packet::request(hardware, UNSPECIFIED, address)));
        }
        let sender = own.unwrap_or(UNSPECIFIED);
        for entry in &mut self.entries {
            let (destination, asking) = match &mut entry.state {
                State::Resolving(asking) => (ethernet::BROADCAST, asking),
                State::Resolved { hardware, refresh: Some(asking), .. } => (*hardware, asking),
                _ => continue,
            };
            if asking.sent < REQUESTS && now >= asking.next {
                *asking = Asking { sent: asking.sent + 1, next: now + REQUEST_INTERVAL };
                return Some((destination, Packet::request(hardware, sender, entry.address)));
            }
        }
        if self.replies.is_empty() {
            return None;
        }
        let reply = self.replies.remove(0);
        Some((reply.target_hardware, reply))
    }

    pub fn next_deadline(&self, now: Duration) -> Option<Duration> {
        if !self.replies.is_empty() || self.probe.is_some() {
            return Some(now);
        }
        let times = self.entries.iter().filter_map(|entry| match entry.state {
            State::Resolving(asking) => Some(asking.next),
            State::Resolved { refresh, .. } => refresh.map(|asking| asking.next),
            State::Failed { .. } => None,
        });
        times.min()
    }
}
