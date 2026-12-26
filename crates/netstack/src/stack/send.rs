//! What leaves the stack: frames for the card and packets of the loopback.

use core::time::Duration;

use abi::{Address, Error, SocketAddress};

use crate::arp::{self, Lookup};
use crate::ethernet::{self, HardwareAddress, Protocol};
use crate::outbox::{Hop, Owner};
use crate::{LARGEST_FRAME, ipv4, udp};

use super::Stack;
use super::receive::Origin;

/// Where the next frame may come from. They take turns, so that none can keep the others waiting.
const SOURCES: usize = 2;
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
        let hardware = self.hardware.filter(|_| self.is_link_up)?;
        let (header, target) = frame.split_at_mut(ethernet::HEADER_BYTES);
        let first = self.turn;
        let payload = (first..first + SOURCES)
            .find_map(|source| {
                let payload = match source % SOURCES {
                    0 => self.next_arp_packet(hardware, now, target),
                    _ => self.next_waiting_packet(now, target),
                };
                self.turn = (source + 1) % SOURCES;
                payload
            })
            // The other sources may just have begun to look for an address.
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
        let length = self.next_loopback_packet(&mut packet);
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

    fn run_timers(&mut self, now: Duration) {
        self.arp.run_timers(now);
    }

    /// When `next_frame` or `deliver_loopback` has work next. Not after `now` if it has some
    /// already.
    pub fn next_deadline(&self, now: Duration) -> Option<Duration> {
        let has_packet = self.outbox.entries().iter().any(|entry| self.can_go(entry.hop, now));
        let arp = self.arp.next_deadline(now).filter(|_| self.has_link());
        [has_packet.then_some(now), arp].into_iter().flatten().min()
    }

    /// Whether a packet can be sent now, or is known not to arrive.
    fn can_go(&self, hop: Hop, now: Duration) -> bool {
        match hop {
            Hop::Loopback => true,
            Hop::Broadcast => self.has_link(),
            Hop::Machine(address) => {
                self.has_link() && self.arp.peek(address, now) != Lookup::Waiting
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
