//! Sockets for UDP and ICMP echo.

use alloc::vec::Vec;

use abi::{DatagramKind, Error, SocketAddress, limits};

use crate::wire::UNSPECIFIED;

/// What a socket keeps of arrived datagrams, with a header for each.
const QUEUE_BYTES: usize = 16 * 1024;
/// The sender's address and the length.
const RECORD_HEADER: usize = 10;
/// Machines that a socket has sent to last, whose errors it believes.
const REMEMBERED_PEERS: usize = 8;

pub(crate) struct Socket {
    pub kind: DatagramKind,
    pub local: SocketAddress,
    /// The address of the socket was taken away.
    pub is_cut_off: bool,
    /// One that `receive_from` hasn't reported yet.
    pub error: Option<Error>,
    queue: Vec<u8>,
    peers: [SocketAddress; REMEMBERED_PEERS],
    next_peer: usize,
}

impl Socket {
    pub fn remember(&mut self, peer: SocketAddress) {
        if !self.peers.contains(&peer) {
            self.peers[self.next_peer] = peer;
            self.next_peer = (self.next_peer + 1) % REMEMBERED_PEERS;
        }
    }

    pub fn has_sent_to(&self, peer: SocketAddress) -> bool {
        self.peers.contains(&peer)
    }

    pub fn failure(&self) -> Option<Error> {
        if self.is_cut_off { Some(Error::Unreachable) } else { self.error }
    }

    /// False if there is no room.
    pub fn deliver(&mut self, sender: SocketAddress, data: &[u8]) -> bool {
        let Ok(length) = u16::try_from(data.len()) else { return false };
        if self.queue.len() + RECORD_HEADER + data.len() > QUEUE_BYTES {
            return false;
        }
        self.queue.extend_from_slice(&sender.to_bytes());
        self.queue.extend_from_slice(&length.to_le_bytes());
        self.queue.extend_from_slice(data);
        true
    }

    pub fn has_datagram(&self) -> bool {
        !self.queue.is_empty()
    }

    /// Gives the oldest datagram to `copy`, at most `limit` bytes of it. It stays if `copy` fails.
    pub fn take(
        &mut self,
        limit: usize,
        copy: impl FnOnce(&[u8]) -> Result<(), Error>,
    ) -> Result<Option<(usize, SocketAddress)>, Error> {
        let Some((&header, rest)) = self.queue.split_first_chunk::<RECORD_HEADER>() else {
            return Ok(None);
        };
        let [address @ .., low, high] = header;
        let length = usize::from(u16::from_le_bytes([low, high])).min(rest.len());
        let sender = SocketAddress::from_bytes(address).unwrap_or_default();
        let given = length.min(limit);
        copy(&rest[..given])?;
        self.queue.drain(..RECORD_HEADER + length);
        Ok(Some((given, sender)))
    }
}

pub(crate) struct Sockets {
    slots: Vec<Option<Socket>>,
    /// Queues of slots without a socket.
    queues: Vec<Vec<u8>>,
}

impl Sockets {
    pub fn new() -> Self {
        Self {
            slots: (0..limits::DATAGRAM_SOCKETS).map(|_| None).collect(),
            queues: (0..limits::DATAGRAM_SOCKETS)
                .map(|_| Vec::with_capacity(QUEUE_BYTES))
                .collect(),
        }
    }

    pub fn open(&mut self, kind: DatagramKind, local: SocketAddress) -> Result<usize, Error> {
        let index = self.slots.iter().position(Option::is_none).ok_or(Error::LimitReached)?;
        let queue = self.queues.pop().ok_or(Error::LimitReached)?;
        self.slots[index] = Some(Socket {
            kind,
            local,
            is_cut_off: false,
            error: None,
            queue,
            peers: [SocketAddress::default(); REMEMBERED_PEERS],
            next_peer: 0,
        });
        Ok(index)
    }

    pub fn close(&mut self, index: usize) {
        if let Some(mut socket) = self.slots.get_mut(index).and_then(Option::take) {
            socket.queue.clear();
            self.queues.push(socket.queue);
        }
    }

    pub fn get(&self, index: usize) -> Option<&Socket> {
        self.slots.get(index)?.as_ref()
    }

    pub fn get_mut(&mut self, index: usize) -> Option<&mut Socket> {
        self.slots.get_mut(index)?.as_mut()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Socket> {
        self.slots.iter().flatten()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (usize, &mut Socket)> {
        self.slots
            .iter_mut()
            .enumerate()
            .filter_map(|(index, slot)| slot.as_mut().map(|socket| (index, socket)))
    }

    pub fn is_in_use(&self, kind: DatagramKind, local: SocketAddress) -> bool {
        self.iter().any(|socket| socket.kind == kind && overlap(socket.local, local))
    }

    /// The socket that gets what is sent to `local`.
    pub fn find(
        &mut self,
        kind: DatagramKind,
        local: SocketAddress,
    ) -> Option<(usize, &mut Socket)> {
        self.iter_mut().find(|(_, socket)| {
            socket.kind == kind && !socket.is_cut_off && takes(socket.local, local)
        })
    }
}

/// Whether what is sent to `address` is for a socket at `local`.
pub(crate) fn takes(local: SocketAddress, address: SocketAddress) -> bool {
    local.port == address.port && (local.address == UNSPECIFIED || local.address == address.address)
}

/// Whether two sockets can't both be open.
pub(crate) fn overlap(first: SocketAddress, second: SocketAddress) -> bool {
    takes(first, second) || takes(second, first)
}
