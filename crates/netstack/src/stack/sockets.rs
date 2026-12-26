//! The calls for sockets of UDP and ICMP echo.

use core::time::Duration;

use abi::{DatagramKind, Error, RawSocketAddresses, SocketAddress, limits};

use crate::dhcp;
use crate::icmp::{self, Direction};
use crate::ipv4;
use crate::outbox::{Hop, Owner};
use crate::wire::{UNSPECIFIED, is_loopback};

use super::Stack;

const FIRST_EPHEMERAL_PORT: u16 = 49152;
const EPHEMERAL_PORTS: u16 = u16::MAX - FIRST_EPHEMERAL_PORT + 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DatagramId(usize);

impl DatagramId {
    pub fn index(self) -> usize {
        self.0
    }
}

impl Stack {
    /// With port 0 the stack chooses one. For echo sockets the port is the identifier in the
    /// requests.
    pub fn open_datagram(
        &mut self,
        kind: DatagramKind,
        mut local: SocketAddress,
    ) -> Result<DatagramId, Error> {
        self.check_local(local)?;
        if local.port == 0 {
            local.port = self
                .choose_port(|stack, port| !stack.has_datagram_port(kind, port))
                .ok_or(Error::LimitReached)?;
        }
        let is_reserved = kind == DatagramKind::Udp
            && (local.port == dhcp::CLIENT_PORT || self.dns.has_port(local.port));
        if is_reserved || self.sockets.is_in_use(kind, local) {
            return Err(Error::AddressInUse);
        }
        self.sockets.open(kind, local).map(DatagramId)
    }

    /// The address must be one of this machine, or zeros for all of them.
    pub(super) fn check_local(&self, local: SocketAddress) -> Result<(), Error> {
        let is_valid = local.address == UNSPECIFIED || self.is_own(local.address);
        if is_valid { Ok(()) } else { Err(Error::AddressInUse) }
    }

    pub(super) fn has_datagram_port(&self, kind: DatagramKind, port: u16) -> bool {
        self.sockets.is_in_use(kind, SocketAddress::new(UNSPECIFIED, port))
            || kind == DatagramKind::Udp && self.dns.has_port(port)
    }

    /// A random port among those that `is_free` accepts.
    pub(super) fn choose_port(&mut self, is_free: impl Fn(&Self, u16) -> bool) -> Option<u16> {
        let start = self.generator.next_u16() % EPHEMERAL_PORTS;
        (0..EPHEMERAL_PORTS)
            .map(|step| FIRST_EPHEMERAL_PORT + (start + step) % EPHEMERAL_PORTS)
            .find(|port| is_free(self, *port))
    }

    /// Queues one datagram of `length` bytes, which `copy` writes. `Ok(false)` if there is no room
    /// now, and then the socket is among the changes as soon as there is.
    pub fn send_to(
        &mut self,
        id: DatagramId,
        peer: SocketAddress,
        length: usize,
        now: Duration,
        copy: impl FnOnce(&mut [u8]) -> Result<(), Error>,
    ) -> Result<bool, Error> {
        let socket = self.sockets.get(id.0).ok_or(Error::InvalidArgument)?;
        let (kind, mut local) = (socket.kind, socket.local);
        if socket.is_cut_off {
            return Err(Error::Unreachable);
        }
        if length > limits::DATAGRAM_BYTES {
            return Err(Error::TooLong);
        }
        if peer.address == UNSPECIFIED || kind == DatagramKind::Udp && peer.port == 0 {
            return Err(Error::InvalidArgument);
        }
        let hop = self.route(peer.address)?;
        if local.address == UNSPECIFIED {
            local.address = self.source_for(peer.address);
        } else if is_loopback(local.address) && hop != Hop::Loopback {
            return Err(Error::Unreachable);
        }
        let owner = Owner::Socket(id.0);
        if !self.outbox.has_room(owner) {
            return Ok(false);
        }
        if self.is_crowded(hop, now) {
            self.dropped += 1;
            return Ok(true);
        }
        let was_queued = match kind {
            DatagramKind::Udp => self.queue_datagram(owner, hop, (local, peer), length, copy)?,
            DatagramKind::Echo => {
                let addresses = (local.address, peer.address, ipv4::ICMP);
                let length = icmp::HEADER_BYTES + length;
                self.queue_packet(owner, hop, addresses, length, |payload| {
                    let (header, data) = payload.split_at_mut(icmp::HEADER_BYTES);
                    copy(data)?;
                    let fields = icmp::echo_header(Direction::Request, local.port, peer.port, data);
                    header.copy_from_slice(&fields);
                    Ok(())
                })?
            }
        };
        if let Some(socket) = self.sockets.get_mut(id.0) {
            socket.remember(peer);
        }
        Ok(was_queued)
    }

    /// Gives the oldest datagram to `copy`, at most `limit` bytes of it, and says how many those
    /// were and who has sent them. `Ok(None)` if there is none. What another machine said about a
    /// datagram that it didn't take is reported once, as an error.
    pub fn receive_from(
        &mut self,
        id: DatagramId,
        limit: usize,
        copy: impl FnOnce(&[u8]) -> Result<(), Error>,
    ) -> Result<Option<(usize, SocketAddress)>, Error> {
        let socket = self.sockets.get_mut(id.0).ok_or(Error::InvalidArgument)?;
        if let Some(error) = socket.failure() {
            socket.error = None;
            return Err(error);
        }
        socket.take(limit, copy)
    }

    /// Whether `receive_from` would give a datagram or an error.
    pub fn can_receive(&self, id: DatagramId) -> bool {
        self.sockets
            .get(id.0)
            .is_none_or(|socket| socket.has_datagram() || socket.failure().is_some())
    }

    pub fn can_send(&self, id: DatagramId) -> bool {
        self.outbox.has_room(Owner::Socket(id.0))
    }

    pub fn datagram_addresses(&self, id: DatagramId) -> RawSocketAddresses {
        let local = self.sockets.get(id.0).map_or(0, |socket| socket.local.to_bits());
        RawSocketAddresses { local, peer: 0 }
    }

    /// What was sent already still goes out, unless many closed sockets wait for that.
    pub fn close_datagram(&mut self, id: DatagramId) {
        self.sockets.close(id.0);
        self.dropped += self.outbox.close_socket(id.0) as u64;
    }
}
