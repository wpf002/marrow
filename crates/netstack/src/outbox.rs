//! Finished packets that wait for the card, for a hardware address or for the loopback.

use alloc::vec;
use alloc::vec::Vec;

use abi::{Address, limits};

use crate::ipv4::LARGEST_PACKET;

/// Where a packet goes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hop {
    /// Back to this machine.
    Loopback,
    /// To all machines on the network of the card.
    Broadcast,
    Machine(Address),
}

impl Hop {
    /// The machine whose hardware address is needed.
    pub fn machine(self) -> Option<Address> {
        match self {
            Self::Machine(address) => Some(address),
            Self::Loopback | Self::Broadcast => None,
        }
    }
}

/// Who has sent a packet. Each has its own share of the room, so none can use up that of others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Owner {
    Socket(usize),
    /// Sockets that were closed before their packets had left.
    ClosedSockets,
    /// Answers to packets that came in.
    Control,
    Resolver,
    Dhcp,
}

const SOCKET_PACKETS: usize = 4;
const CLOSED_SOCKET_PACKETS: usize = 8;
const CONTROL_PACKETS: usize = 16;
const RESOLVER_PACKETS: usize = 8;
const DHCP_PACKETS: usize = 2;
const PACKETS: usize = limits::DATAGRAM_SOCKETS * SOCKET_PACKETS
    + CLOSED_SOCKET_PACKETS
    + CONTROL_PACKETS
    + RESOLVER_PACKETS
    + DHCP_PACKETS;

impl Owner {
    const fn share(self) -> usize {
        match self {
            Self::Socket(_) => SOCKET_PACKETS,
            Self::ClosedSockets => CLOSED_SOCKET_PACKETS,
            Self::Control => CONTROL_PACKETS,
            Self::Resolver => RESOLVER_PACKETS,
            Self::Dhcp => DHCP_PACKETS,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Entry {
    pub owner: Owner,
    pub hop: Hop,
    slot: usize,
    length: usize,
}

pub(crate) struct Outbox {
    bytes: Vec<u8>,
    free: Vec<usize>,
    /// Oldest first.
    entries: Vec<Entry>,
}

impl Outbox {
    pub fn new() -> Self {
        Self {
            bytes: vec![0; PACKETS * LARGEST_PACKET],
            free: (0..PACKETS).collect(),
            entries: Vec::with_capacity(PACKETS),
        }
    }

    pub fn has_room(&self, owner: Owner) -> bool {
        self.entries.iter().filter(|entry| entry.owner == owner).count() < owner.share()
    }

    /// `build` writes the packet and gives its length. Nothing is added if it fails.
    /// `Ok(false)` if there is no room.
    pub fn add<E>(
        &mut self,
        owner: Owner,
        hop: Hop,
        build: impl FnOnce(&mut [u8]) -> Result<usize, E>,
    ) -> Result<bool, E> {
        if !self.has_room(owner) {
            return Ok(false);
        }
        let Some(&slot) = self.free.last() else { return Ok(false) };
        let start = slot * LARGEST_PACKET;
        let length = build(&mut self.bytes[start..start + LARGEST_PACKET])?;
        self.free.pop();
        self.entries.push(Entry { owner, hop, slot, length: length.min(LARGEST_PACKET) });
        Ok(true)
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Takes out the packet with this place among the entries and copies it to `target` as far as
    /// that has room.
    pub fn take(&mut self, index: usize, target: &mut [u8]) -> usize {
        let entry = self.remove(index);
        let length = entry.length.min(target.len());
        let start = entry.slot * LARGEST_PACKET;
        target[..length].copy_from_slice(&self.bytes[start..start + length]);
        length
    }

    pub fn remove(&mut self, index: usize) -> Entry {
        let entry = self.entries.remove(index);
        self.free.push(entry.slot);
        entry
    }

    /// Lets the packets of a socket go without it, so that none of them concerns the next socket
    /// with this number. Returns how many had no room.
    pub fn close_socket(&mut self, index: usize) -> usize {
        let owned = |entry: &Entry| entry.owner == Owner::Socket(index);
        while self.has_room(Owner::ClosedSockets)
            && let Some(entry) = self.entries.iter_mut().find(|entry| owned(entry))
        {
            entry.owner = Owner::ClosedSockets;
        }
        let count = self.entries.len();
        self.discard(owned);
        count - self.entries.len()
    }

    pub fn discard(&mut self, mut is_unwanted: impl FnMut(&Entry) -> bool) {
        let free = &mut self.free;
        self.entries.retain(|entry| {
            let is_unwanted = is_unwanted(entry);
            if is_unwanted {
                free.push(entry.slot);
            }
            !is_unwanted
        });
    }
}
