//! Name queries, and the messages of the DHCP client and the resolver.

use core::time::Duration;

use abi::{Address, DatagramKind, Error, SocketAddress};

use crate::dhcp::{self, Action};
use crate::dns::{self, ResolvedAddresses};
use crate::ipv4::Packet;
use crate::outbox::{Hop, Owner};
use crate::udp;
use crate::wire::{BROADCAST, UNSPECIFIED};

use super::Stack;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueryId(usize);

impl QueryId {
    pub fn index(self) -> usize {
        self.0
    }
}

impl Stack {
    /// Looks for the addresses of a name.
    pub fn start_query(&mut self, name: &str, now: Duration) -> Result<QueryId, Error> {
        let [first_server, ..] = self.settings.name_servers;
        let has_server = first_server != UNSPECIFIED;
        self.dns.start(name, has_server, now).map(QueryId)
    }

    /// `None` while the search goes on.
    pub fn query_result(&self, id: QueryId) -> Option<Result<ResolvedAddresses, Error>> {
        self.dns.result(id.0)
    }

    /// Also stops the search. The id is invalid from now on.
    pub fn end_query(&mut self, id: QueryId) {
        self.dns.end(id.0);
    }

    pub(super) fn run_resolver(&mut self, now: Duration) {
        let servers = self.settings.name_servers;
        while self.dns.is_due(&servers, now, &mut self.changes) {
            let id = self.generator.next_u16();
            let port =
                self.choose_port(|stack, port| !stack.has_datagram_port(DatagramKind::Udp, port));
            let Some((server, name)) = self.dns.ask(&servers, (id, port.unwrap_or(0)), now) else {
                return;
            };
            let mut question = [0; dns::LONGEST_QUESTION];
            let length = dns::write_question(id, &name, &mut question).unwrap_or(0);
            // A question that can't be sent counts as lost.
            let was_sent = port.is_some_and(|port| {
                self.send_message(Owner::Resolver, port, server, &question[..length], now)
            });
            self.dropped += u64::from(!was_sent);
        }
    }

    fn send_message(
        &mut self,
        owner: Owner,
        port: u16,
        server: SocketAddress,
        message: &[u8],
        now: Duration,
    ) -> bool {
        let Ok(hop) = self.route(server.address) else { return false };
        let source = SocketAddress::new(self.source_for(server.address), port);
        !self.is_crowded(hop, now) && self.queue_message(owner, hop, (source, server), message)
    }

    fn queue_message(
        &mut self,
        owner: Owner,
        hop: Hop,
        addresses: (SocketAddress, SocketAddress),
        message: &[u8],
    ) -> bool {
        let queued = self.queue_datagram(owner, hop, addresses, message.len(), |target| {
            target.copy_from_slice(message);
            Ok(())
        });
        queued == Ok(true)
    }

    pub(super) fn run_dhcp(&mut self, now: Duration) {
        let Some(hardware) = self.hardware else { return };
        while let Some(action) = self.dhcp.next_action(now, &mut self.generator) {
            let (request, server) = match action {
                Action::Apply(settings) => {
                    self.apply(settings);
                    continue;
                }
                Action::Probe(address) => {
                    self.arp.probe(address);
                    continue;
                }
                Action::Send(request, server) => (request, server),
            };
            let mut message = [0; dhcp::MESSAGE_BYTES];
            let was_written = request.write(hardware, &mut message).is_some();
            let was_sent = was_written
                && match server {
                    Some(server) => {
                        let server = SocketAddress::new(server, dhcp::SERVER_PORT);
                        self.send_message(Owner::Dhcp, dhcp::CLIENT_PORT, server, &message, now)
                    }
                    None => {
                        let source = request.current.unwrap_or(UNSPECIFIED);
                        let source = SocketAddress::new(source, dhcp::CLIENT_PORT);
                        let all = SocketAddress::new(BROADCAST, dhcp::SERVER_PORT);
                        self.queue_message(Owner::Dhcp, Hop::Broadcast, (source, all), &message)
                    }
                };
            self.dropped += u64::from(!was_sent);
        }
    }

    /// Takes answers for the DHCP client, which come before the card has an address. False if the
    /// packet is something else.
    pub(super) fn receive_dhcp(&mut self, packet: &Packet<'_>, now: Duration) -> bool {
        let is_for_client = |address: Address| {
            address == BROADCAST
                || self.own_address() == Some(address)
                || self.dhcp.offered() == Some(address)
        };
        let Some(hardware) = self.hardware else { return false };
        if !dhcp::is_reply(packet.payload) || !is_for_client(packet.destination) {
            return false;
        }
        match udp::parse(packet.payload, packet.source, packet.destination) {
            Some(datagram) => {
                self.dhcp.receive(datagram.payload, now, &mut self.generator, hardware);
            }
            None => self.dropped += 1,
        }
        true
    }
}
