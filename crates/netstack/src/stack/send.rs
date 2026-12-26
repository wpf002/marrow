//! What leaves the stack: frames for the card and packets of the loopback.

use core::time::Duration;

use abi::{Address, Error, SocketAddress, limits};

use crate::arp::{self, Lookup};
use crate::ethernet::{self, HardwareAddress, Protocol};
use crate::outbox::{Hop, Owner};
use crate::tcp::Reset;
use crate::{LARGEST_FRAME, ipv4, udp};

use super::Stack;
use super::receive::Origin;

/// Where the next frame may come from. They take turns, so that none can keep the others waiting.
const SOURCES: usize = 3;
/// Packets that wait for the same hardware address.
const WAITING_PACKETS: usize = 3;

/// A payload that lies in the frame already.
struct Payload {
    destination: HardwareAddress,
    protocol: Protocol,
    length: usize,
}

impl Stack {
    /// Runs what is due and writes the next frame for the card. `None` if there is nothing to send.
    pub fn next_frame(&mut self, now: Duration, frame: &mut [u8; LARGEST_FRAME]) -> Option<usize> {
        self.run_timers(now);
        let (header, target) = frame.split_at_mut(ethernet::HEADER_BYTES);
        let Some(hardware) = self.hardware.filter(|_| self.is_link_up) else {
            // Without a link the segments are lost, and the connections find out in their time.
            self.next_segment(now, target);
            return None;
        };
        self.begin_lookup(now);
        let first = self.turn;
        let payload = (first..first + SOURCES)
            .find_map(|source| {
                let payload = match source % SOURCES {
                    0 => self.next_arp_packet(hardware, now, target),
                    1 => self.next_waiting_packet(now, target),
                    _ => self.next_segment(now, target),
                };
                self.turn = (source + 1) % SOURCES;
                payload
            })
            // The other sources may just have noticed that an address was found long ago.
            .or_else(|| self.next_arp_packet(hardware, now, target))?;
        header.copy_from_slice(&ethernet::header(payload.destination, hardware, payload.protocol));
        self.frames_sent += 1;
        Some(ethernet::HEADER_BYTES + payload.length)
    }

    fn next_arp_packet(
        &mut self,
        hardware: HardwareAddress,
        now: Duration,
        target: &mut [u8],
    ) -> Option<Payload> {
        let (destination, packet) = self.arp.next_packet(hardware, self.own_address(), now)?;
        target.get_mut(..arp::PACKET_BYTES)?.copy_from_slice(&packet.to_bytes());
        Some(Payload { destination, protocol: Protocol::Arp, length: arp::PACKET_BYTES })
    }

    fn next_waiting_packet(&mut self, now: Duration, target: &mut [u8]) -> Option<Payload> {
        let mut index = 0;
        while let Some(&entry) = self.outbox.entries().get(index) {
            let destination = match self.find_hardware(entry.hop, now) {
                Lookup::Found(destination) => destination,
                Lookup::Waiting | Lookup::Unknown => {
                    index += 1;
                    continue;
                }
                Lookup::Failed => {
                    self.outbox.remove(index);
                    self.fail_socket(entry.owner, Error::Unreachable);
                    continue;
                }
            };
            let length = self.outbox.take(index, target);
            self.tell_of_room(entry.owner);
            return Some(Payload { destination, protocol: Protocol::Ipv4, length });
        }
        None
    }

    /// Connections send in turn.
    fn next_segment(&mut self, now: Duration, target: &mut [u8]) -> Option<Payload> {
        let first = self.connection_turn;
        for index in (first..first + limits::CONNECTIONS).map(|index| index % limits::CONNECTIONS) {
            let Some((local, peer)) = self.tcp.sender(index) else { continue };
            let destination = match self.route(peer.address) {
                Ok(Hop::Loopback) => continue,
                Ok(hop) => self.find_hardware(hop, now),
                Err(_) => {
                    self.tcp.lose(index, now, target);
                    continue;
                }
            };
            match destination {
                Lookup::Found(destination) => {
                    self.connection_turn = index + 1;
                    let length = self.write_segment(index, (local, peer), now, target)?;
                    return Some(Payload { destination, protocol: Protocol::Ipv4, length });
                }
                Lookup::Failed => self.tcp.miss(index, now, target, &mut self.changes),
                Lookup::Waiting | Lookup::Unknown => {}
            }
        }
        None
    }

    /// Writes the packet with the next segment of a connection.
    fn write_segment(
        &mut self,
        index: usize,
        (local, peer): (SocketAddress, SocketAddress),
        now: Duration,
        target: &mut [u8],
    ) -> Option<usize> {
        let (header, payload) = target.split_first_chunk_mut::<{ ipv4::HEADER_BYTES }>()?;
        let length = self.tcp.send(index, now, payload)?;
        self.identification = self.identification.wrapping_add(1);
        let fields = ipv4::Header {
            source: local.address,
            destination: peer.address,
            protocol: ipv4::TCP,
            identification: self.identification,
        };
        *header = ipv4::header(fields, length);
        Some(ipv4::HEADER_BYTES + length)
    }

    /// Asks for one address that something waits for, if there is a place for it. Packets and
    /// connections take turns, and so do the connections, whatever else they send. So nobody
    /// takes all the places that become free. Each beginning leads to a frame, so there is another
    /// call for the next one.
    fn begin_lookup(&mut self, now: Duration) {
        let is_new = |address: &Address| self.arp.peek(*address, now) == Lookup::Unknown;
        let packet = || {
            let hops = self.outbox.entries().iter().map(|entry| entry.hop);
            hops.filter_map(Hop::machine).find(is_new).map(|address| (address, None))
        };
        let connection = || {
            let turns = self.lookup_turn..self.lookup_turn + limits::CONNECTIONS;
            turns.map(|index| index % limits::CONNECTIONS).find_map(|index| {
                let (_, peer) = self.tcp.sender(index)?;
                let address = self.route(peer.address).ok()?.machine().filter(is_new)?;
                Some((address, Some(index)))
            })
        };
        let next = if self.is_connection_lookup {
            connection().or_else(packet)
        } else {
            packet().or_else(connection)
        };
        let Some((address, connection)) = next else { return };
        self.is_connection_lookup = connection.is_none();
        if let Some(index) = connection {
            self.lookup_turn = index + 1;
        }
        self.arp.begin(address, now);
    }

    /// `Unknown` for the loopback, which has no hardware.
    fn find_hardware(&mut self, hop: Hop, now: Duration) -> Lookup {
        match hop {
            Hop::Loopback => Lookup::Unknown,
            Hop::Broadcast => Lookup::Found(ethernet::BROADCAST),
            Hop::Machine(address) => self.arp.look_up(address, now),
        }
    }

    fn tell_of_room(&mut self, owner: Owner) {
        if let Owner::Socket(index) = owner {
            self.changes.datagrams.insert(index);
        }
    }

    fn fail_socket(&mut self, owner: Owner, error: Error) {
        self.tell_of_room(owner);
        if let Owner::Socket(index) = owner
            && let Some(socket) = self.sockets.get_mut(index)
        {
            socket.error = Some(error);
        }
    }

    /// Handles one packet of the loopback. False if there was none.
    pub fn deliver_loopback(&mut self, now: Duration) -> bool {
        self.run_timers(now);
        let mut packet = core::mem::take(&mut self.loopback_packet);
        // Connections and other senders take turns.
        self.is_loopback_turn = !self.is_loopback_turn;
        let length = if self.is_loopback_turn {
            self.next_loopback_segment(now, &mut packet)
                .or_else(|| self.next_loopback_packet(&mut packet))
        } else {
            self.next_loopback_packet(&mut packet)
                .or_else(|| self.next_loopback_segment(now, &mut packet))
        };
        if let Some(bytes) = length.and_then(|length| packet.get(..length)) {
            self.receive_packet(bytes, Origin::Loopback, now);
        }
        self.loopback_packet = packet;
        length.is_some()
    }

    fn next_loopback_packet(&mut self, target: &mut [u8]) -> Option<usize> {
        let index = self.outbox.entries().iter().position(|entry| entry.hop == Hop::Loopback)?;
        let owner = self.outbox.entries().get(index)?.owner;
        let length = self.outbox.take(index, target);
        self.tell_of_room(owner);
        Some(length)
    }

    fn next_loopback_segment(&mut self, now: Duration, target: &mut [u8]) -> Option<usize> {
        let first = self.loopback_connection_turn;
        let mut indexes =
            (first..first + limits::CONNECTIONS).map(|index| index % limits::CONNECTIONS);
        let (index, addresses) = indexes.find_map(|index| {
            let addresses = self.tcp.sender(index)?;
            self.is_own(addresses.1.address).then_some((index, addresses))
        })?;
        self.loopback_connection_turn = index + 1;
        self.write_segment(index, addresses, now, target)
    }

    fn run_timers(&mut self, now: Duration) {
        self.run_dhcp(now);
        self.run_resolver(now);
        self.arp.run_timers(now);
        self.change_connections(|connection| connection.run_timers(now));
    }

    /// A reset that has no room is lost, like one on the way.
    pub(super) fn send_reset(&mut self, reset: Reset) {
        let Ok(hop) = self.route(reset.peer.address) else { return };
        let bytes = reset.to_bytes();
        let addresses = (reset.local.address, reset.peer.address, ipv4::TCP);
        let queued = self.queue_packet(Owner::Control, hop, addresses, bytes.len(), |payload| {
            payload.copy_from_slice(&bytes);
            Ok(())
        });
        self.dropped += u64::from(queued != Ok(true));
    }

    /// When `next_frame` or `deliver_loopback` has work next. Not after `now` if it has some
    /// already.
    pub fn next_deadline(&self, now: Duration) -> Option<Duration> {
        let packet = self.outbox.entries().iter().filter_map(|entry| self.can_go(entry.hop, now));
        let arp = self.arp.next_deadline(now).filter(|_| self.has_link());
        let segment =
            (0..limits::CONNECTIONS).filter_map(|index| self.tcp.sender(index)).filter_map(
                |(_, peer)| self.route(peer.address).map_or(Some(now), |hop| self.can_go(hop, now)),
            );
        let dhcp = self.dhcp.next_deadline(now).filter(|_| self.hardware.is_some());
        [packet.min(), segment.min(), arp, self.tcp.next_deadline(), dhcp, self.dns.next_deadline()]
            .into_iter()
            .flatten()
            .min()
    }

    /// When a packet can be sent, is known not to arrive, or can have its machine looked for.
    /// `None` if something else has to happen first.
    fn can_go(&self, hop: Hop, now: Duration) -> Option<Duration> {
        match hop {
            Hop::Loopback => Some(now),
            Hop::Broadcast => self.has_link().then_some(now),
            Hop::Machine(address) => {
                self.has_link().then(|| self.arp.next_news(address, now)).flatten()
            }
        }
    }

    /// `fill` writes `length` bytes after the header. False if there was no room, or if too many
    /// packets wait for the same machine already.
    pub(super) fn queue_packet(
        &mut self,
        owner: Owner,
        hop: Hop,
        (source, destination, protocol): (Address, Address, u8),
        length: usize,
        fill: impl FnOnce(&mut [u8]) -> Result<(), Error>,
    ) -> Result<bool, Error> {
        self.identification = self.identification.wrapping_add(1);
        let identification = self.identification;
        self.outbox.add(owner, hop, |packet| {
            let (header, rest) = packet.split_at_mut(ipv4::HEADER_BYTES);
            fill(rest.get_mut(..length).ok_or(Error::TooLong)?)?;
            let fields = ipv4::Header { source, destination, protocol, identification };
            header.copy_from_slice(&ipv4::header(fields, length));
            Ok(ipv4::HEADER_BYTES + length)
        })
    }

    pub(super) fn queue_datagram(
        &mut self,
        owner: Owner,
        hop: Hop,
        (source, destination): (SocketAddress, SocketAddress),
        length: usize,
        copy: impl FnOnce(&mut [u8]) -> Result<(), Error>,
    ) -> Result<bool, Error> {
        let addresses = (source.address, destination.address, ipv4::UDP);
        self.queue_packet(owner, hop, addresses, udp::HEADER_BYTES + length, |payload| {
            let (header, data) = payload.split_at_mut(udp::HEADER_BYTES);
            copy(data)?;
            header.copy_from_slice(&udp::header(source, destination, data));
            Ok(())
        })
    }

    /// Whether as many packets as allowed wait for the hardware address already.
    pub(super) fn is_crowded(&self, hop: Hop, now: Duration) -> bool {
        let Hop::Machine(address) = hop else { return false };
        !matches!(self.arp.peek(address, now), Lookup::Found(_))
            && self.outbox.entries().iter().filter(|entry| entry.hop == hop).count()
                >= WAITING_PACKETS
    }
}
