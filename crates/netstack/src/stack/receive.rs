//! What comes into the stack.

use core::time::Duration;

use abi::{Address, DatagramKind, Error, SocketAddress};

use crate::arp::{self, Operation};
use crate::ethernet::{self, Protocol};
use crate::icmp::{self, Direction, Failure, Message};
use crate::ipv4::{self, Packet};
use crate::outbox::Owner;
use crate::tcp::{self, Sequence};
use crate::udp;
use crate::wire::{UNSPECIFIED, is_host, read_u16, read_u32};

use super::Stack;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Origin {
    Card { is_broadcast: bool },
    Loopback,
}

/// Why a packet went no further. Those for others don't count as dropped.
pub(super) enum Refusal {
    ForOthers,
    Dropped,
}

pub(super) type Handled = Result<(), Refusal>;

impl Stack {
    pub fn receive_frame(&mut self, frame: &[u8], now: Duration) {
        self.frames_received += 1;
        let Some(hardware) = self.hardware else { return };
        let Some(frame) = ethernet::parse(frame) else {
            self.dropped += 1;
            return;
        };
        let is_broadcast = frame.destination == ethernet::BROADCAST;
        if !is_broadcast && frame.destination != hardware {
            return;
        }
        match frame.protocol {
            Some(Protocol::Ipv4) => {
                self.receive_packet(frame.payload, Origin::Card { is_broadcast }, now);
            }
            Some(Protocol::Arp) => self.receive_arp(frame.payload, frame.source, now),
            None => {}
        }
    }

    fn receive_arp(&mut self, bytes: &[u8], source: [u8; 6], now: Duration) {
        let Some(packet) = arp::Packet::parse(bytes) else {
            self.dropped += 1;
            return;
        };
        let Some(hardware) = self.hardware else { return };
        if packet.sender_hardware != hardware {
            // A machine that asks whether it can have an address says so with a sender of zeros.
            let user = if packet.sender == UNSPECIFIED { packet.target } else { packet.sender };
            self.dhcp.report_user(user, now, &mut self.generator);
        }
        let Some(own) = self.own_address() else { return };
        if packet.sender_hardware != source || packet.target != own || packet.sender == own {
            return;
        }
        let was_taken = match packet.operation {
            Operation::Request if ethernet::is_single(source) => self.arp.answer(&packet, hardware),
            Operation::Reply if packet.target_hardware == hardware => {
                self.arp.receive_reply(&packet, now);
                true
            }
            _ => true,
        };
        self.dropped += u64::from(!was_taken);
    }

    pub(super) fn receive_packet(&mut self, bytes: &[u8], origin: Origin, now: Duration) {
        let handled = match ipv4::parse(bytes) {
            Some(packet) => self.handle_packet(&packet, bytes, origin, now),
            None => Err(Refusal::Dropped),
        };
        self.dropped += u64::from(matches!(handled, Err(Refusal::Dropped)));
    }

    fn handle_packet(
        &mut self,
        packet: &Packet<'_>,
        bytes: &[u8],
        origin: Origin,
        now: Duration,
    ) -> Handled {
        let mut is_broadcast = false;
        if let Origin::Card { is_broadcast: is_link_broadcast } = origin {
            if packet.protocol == ipv4::UDP && self.receive_dhcp(packet, now) {
                return Ok(());
            }
            let network = self.settings.network.ok_or(Refusal::ForOthers)?;
            if !is_host(packet.source)
                || packet.source == network.address
                || network.is_broadcast(packet.source)
            {
                return Err(Refusal::Dropped);
            }
            is_broadcast = network.is_broadcast(packet.destination);
            if !is_broadcast && (packet.destination != network.address || is_link_broadcast) {
                return Err(Refusal::ForOthers);
            }
        }
        match packet.protocol {
            ipv4::ICMP => self.receive_icmp(packet, is_broadcast),
            ipv4::UDP => self.receive_udp(packet, bytes, is_broadcast, now),
            ipv4::TCP if !is_broadcast => self.receive_segment(packet, now),
            _ => Ok(()),
        }
    }

    fn receive_segment(&mut self, packet: &Packet<'_>, now: Duration) -> Handled {
        let segment = tcp::parse(packet.payload, packet.source, packet.destination)
            .ok_or(Refusal::Dropped)?;
        let local = SocketAddress::new(packet.destination, segment.header.destination_port);
        let peer = SocketAddress::new(packet.source, segment.header.source_port);
        let (generator, changes) = (&mut self.generator, &mut self.changes);
        if let Some(reset) = self.tcp.receive(&segment, (local, peer), now, generator, changes) {
            self.send_reset(reset);
        }
        Ok(())
    }

    fn receive_icmp(&mut self, packet: &Packet<'_>, is_broadcast: bool) -> Handled {
        match icmp::parse(packet.payload).ok_or(Refusal::Dropped)? {
            Message::Echo { direction: Direction::Request, .. } if is_broadcast => Ok(()),
            Message::Echo { direction: Direction::Request, identifier, sequence, data } => {
                let header = icmp::echo_header(Direction::Reply, identifier, sequence, data);
                self.answer(packet, ipv4::ICMP, &header, data)
            }
            Message::Echo { direction: Direction::Reply, identifier, sequence, data } => {
                let local = SocketAddress::new(packet.destination, identifier);
                let peer = SocketAddress::new(packet.source, sequence);
                self.deliver(DatagramKind::Echo, local, peer, data).unwrap_or(Ok(()))
            }
            Message::Error { failure, quoted } => {
                self.receive_failure(failure, &quoted);
                Ok(())
            }
            Message::Other => Ok(()),
        }
    }

    /// `None` if there is no socket for the datagram.
    fn deliver(
        &mut self,
        kind: DatagramKind,
        local: SocketAddress,
        peer: SocketAddress,
        data: &[u8],
    ) -> Option<Handled> {
        let (index, socket) = self.sockets.find(kind, local)?;
        if !socket.deliver(peer, data) {
            return Some(Err(Refusal::Dropped));
        }
        self.changes.datagrams.insert(index);
        Some(Ok(()))
    }

    /// An error counts only if a socket may have sent the packet that it is about.
    fn receive_failure(&mut self, failure: Failure, quoted: &Packet<'_>) {
        if !self.is_own(quoted.source) {
            return;
        }
        let error = match failure {
            Failure::Refused => Error::ConnectionRefused,
            Failure::Unreachable => Error::Unreachable,
        };
        let (kind, places) = match quoted.protocol {
            ipv4::UDP => (Some(DatagramKind::Udp), [0, 2]),
            ipv4::ICMP => (Some(DatagramKind::Echo), [4, 6]),
            ipv4::TCP => (None, [0, 2]),
            _ => return,
        };
        let [Some(local), Some(peer)] = places.map(|place| read_u16(quoted.payload, place)) else {
            return;
        };
        let local = SocketAddress::new(quoted.source, local);
        let peer = SocketAddress::new(quoted.destination, peer);
        let Some(kind) = kind else {
            if let Some(sequence) = read_u32(quoted.payload, 4) {
                let addresses = (local, peer);
                self.tcp.receive_failure(addresses, Sequence(sequence), error, &mut self.changes);
            }
            return;
        };
        if let Some((index, socket)) = self.sockets.find(kind, local)
            && socket.has_sent_to(peer)
        {
            socket.error = Some(error);
            self.changes.datagrams.insert(index);
        }
    }

    fn receive_udp(
        &mut self,
        packet: &Packet<'_>,
        bytes: &[u8],
        is_broadcast: bool,
        now: Duration,
    ) -> Handled {
        let datagram = udp::parse(packet.payload, packet.source, packet.destination)
            .ok_or(Refusal::Dropped)?;
        let local = SocketAddress::new(packet.destination, datagram.destination_port);
        let peer = SocketAddress::new(packet.source, datagram.source_port);
        let changes = &mut self.changes;
        if self.dns.receive(local.port, peer, datagram.payload, now, changes) {
            return Ok(());
        }
        if let Some(handled) = self.deliver(DatagramKind::Udp, local, peer, datagram.payload) {
            return handled;
        }
        if is_broadcast || !self.errors.allows(icmp::ERRORS_PER_SECOND, now) {
            return Ok(());
        }
        let quoted_length = ipv4::header_length(bytes)
            .map_or(bytes.len(), |length| bytes.len().min(length + icmp::QUOTED_PAYLOAD));
        let quoted = &bytes[..quoted_length];
        self.answer(packet, ipv4::ICMP, &icmp::port_unreachable_header(quoted), quoted)
    }

    /// Sends something back to where a packet came from.
    pub(super) fn answer(
        &mut self,
        packet: &Packet<'_>,
        protocol: u8,
        header: &[u8],
        data: &[u8],
    ) -> Handled {
        let source: Address = packet.destination;
        let Ok(hop) = self.route(packet.source) else { return Err(Refusal::Dropped) };
        let length = header.len() + data.len();
        let addresses = (source, packet.source, protocol);
        let queued = self.queue_packet(Owner::Control, hop, addresses, length, |payload| {
            let (start, rest) = payload.split_at_mut(header.len());
            start.copy_from_slice(header);
            rest.copy_from_slice(data);
            Ok(())
        });
        if queued == Ok(true) { Ok(()) } else { Err(Refusal::Dropped) }
    }
}
