//! Puts the protocols together.

mod connections;
mod receive;
mod send;
mod services;
mod sockets;

use alloc::vec;
use alloc::vec::Vec;
use core::time::Duration;

use abi::{Address, Error, LeaseState, NetworkMode, RawNetworkConfiguration, RawNetworkStatus};

use crate::arp;
use crate::changes::Changes;
use crate::datagram::Sockets;
use crate::dhcp;
use crate::dns;
use crate::ethernet::HardwareAddress;
use crate::ipv4::LARGEST_PACKET;
use crate::outbox::{Hop, Outbox, Owner};
use crate::random::Generator;
use crate::rate::RateLimit;
use crate::settings::{Settings, static_settings};
use crate::tcp;
use crate::wire::{LOOPBACK, UNSPECIFIED, is_host, is_loopback};

pub use connections::{ConnectionId, ListenerId};
pub use services::QueryId;
pub use sockets::DatagramId;

/// All protocols and their sockets, for one network card and the loopback.
pub struct Stack {
    generator: Generator,
    hardware: Option<HardwareAddress>,
    is_link_up: bool,
    mode: NetworkMode,
    settings: Settings,
    arp: arp::Resolver,
    outbox: Outbox,
    sockets: Sockets,
    tcp: tcp::Table,
    dhcp: dhcp::Client,
    dns: dns::Resolver,
    /// Of the next packet of IPv4.
    identification: u16,
    /// For errors of ICMP that the stack sends.
    errors: RateLimit,
    /// Which source of frames is asked first.
    turn: usize,
    /// Which connection is asked first, for the card and for the loopback.
    connection_turn: usize,
    /// The connection that may look for its machine next.
    lookup_turn: usize,
    /// Whether connections come before packets in looking for a machine.
    is_connection_lookup: bool,
    loopback_connection_turn: usize,
    /// Holds the packet of the loopback that is being handled.
    loopback_packet: Vec<u8>,
    /// Whether a connection goes before the waiting packets of the loopback.
    is_loopback_turn: bool,
    frames_sent: u64,
    frames_received: u64,
    dropped: u64,
    changes: Changes,
}

impl Stack {
    /// All that others mustn't be able to guess depends on `seed`.
    pub fn new(seed: [u8; 32]) -> Self {
        let mut generator = Generator::new(seed);
        let mut dhcp = dhcp::Client::new();
        dhcp.start(Duration::ZERO, &mut generator);
        Self {
            identification: generator.next_u16(),
            generator,
            hardware: None,
            is_link_up: false,
            mode: NetworkMode::Dhcp,
            settings: Settings::default(),
            arp: arp::Resolver::new(),
            outbox: Outbox::new(),
            sockets: Sockets::new(),
            tcp: tcp::Table::new(),
            dhcp,
            dns: dns::Resolver::new(),
            errors: RateLimit::default(),
            turn: 0,
            connection_turn: 0,
            lookup_turn: 0,
            is_connection_lookup: false,
            loopback_connection_turn: 0,
            loopback_packet: vec![0; LARGEST_PACKET],
            is_loopback_turn: false,
            frames_sent: 0,
            frames_received: 0,
            dropped: 0,
            changes: Changes::default(),
        }
    }

    /// Mixes bytes into the random numbers. They get no worse if somebody knows the bytes.
    pub fn stir(&mut self, entropy: &[u8]) {
        self.generator.stir(entropy);
    }

    pub fn attach_card(&mut self, hardware_address: HardwareAddress) {
        self.hardware = Some(hardware_address);
    }

    pub fn set_link(&mut self, is_up: bool, now: Duration) {
        if self.is_link_up == is_up {
            return;
        }
        self.is_link_up = is_up;
        self.arp.clear();
        self.discard_outgoing(|_| true);
        self.dhcp.set_link(is_up, now, &mut self.generator);
        if is_up {
            self.change_connections(|connection| {
                connection.hurry(now);
                None
            });
        }
    }

    /// Changes how the card gets its address. If the address changes, the connections and sockets
    /// that use it fail.
    pub fn configure(
        &mut self,
        configuration: &RawNetworkConfiguration,
        now: Duration,
    ) -> Result<(), Error> {
        let mode = NetworkMode::from_number(configuration.mode).ok_or(Error::InvalidArgument)?;
        let settings = match mode {
            NetworkMode::Static => static_settings(configuration).ok_or(Error::InvalidArgument)?,
            NetworkMode::Off | NetworkMode::Dhcp => {
                let empty =
                    RawNetworkConfiguration { mode: configuration.mode, ..Default::default() };
                if *configuration != empty {
                    return Err(Error::InvalidArgument);
                }
                Settings::default()
            }
        };
        self.mode = mode;
        if mode == NetworkMode::Dhcp {
            self.dhcp.start(now, &mut self.generator);
        } else {
            self.dhcp.stop();
        }
        self.discard_outgoing(|owner| owner == Owner::Dhcp);
        self.apply(settings);
        Ok(())
    }

    fn apply(&mut self, settings: Settings) {
        let old = core::mem::replace(&mut self.settings, settings);
        if old.network != settings.network || old.gateway != settings.gateway {
            self.arp.clear();
            self.discard_outgoing(|owner| owner != Owner::Dhcp);
        }
        if old != settings {
            self.dns.reset(&mut self.changes);
        }
        if let Some(address) = old.network.map(|network| network.address)
            && !self.is_own(address)
        {
            for (index, socket) in self.sockets.iter_mut() {
                if socket.local.address == address {
                    socket.is_cut_off = true;
                    self.changes.datagrams.insert(index);
                }
            }
            self.tcp.cut_off(address, &mut self.changes);
        }
    }

    pub fn status(&self, now: Duration) -> RawNetworkStatus {
        let network = self.settings.network;
        let lease_state = if self.has_link() { self.dhcp.state() } else { LeaseState::Idle };
        let lease_end = self.dhcp.end_of_lease();
        let mut hardware_address = [0; 8];
        if let Some(hardware) = self.hardware {
            hardware_address[..hardware.len()].copy_from_slice(&hardware);
        }
        RawNetworkStatus {
            configuration: RawNetworkConfiguration {
                mode: self.mode as u32,
                prefix_length: network.map_or(0, |network| network.prefix_length),
                address: self.own_address().unwrap_or(UNSPECIFIED),
                gateway: self.settings.gateway.unwrap_or(UNSPECIFIED),
                name_servers: self.settings.name_servers,
            },
            lease_state: lease_state as u32,
            has_card: u32::from(self.hardware.is_some()),
            is_link_up: u32::from(self.has_link()),
            lease_seconds: lease_end.map_or(u64::MAX, |end| end.saturating_sub(now).as_secs()),
            hardware_address,
            frames_sent: self.frames_sent,
            frames_received: self.frames_received,
            dropped: self.dropped,
            connections: self.tcp.connection_count() as u32,
            listeners: self.tcp.listener_count() as u32,
            half_open: self.tcp.half_open_count() as u32,
            datagram_sockets: self.sockets.iter().count() as u32,
        }
    }

    /// What changed since the last call. Any wait on these may be able to go on.
    pub fn take_changes(&mut self) -> Changes {
        core::mem::take(&mut self.changes)
    }

    fn has_link(&self) -> bool {
        self.hardware.is_some() && self.is_link_up
    }

    fn own_address(&self) -> Option<Address> {
        self.settings.network.map(|network| network.address)
    }

    fn is_own(&self, address: Address) -> bool {
        is_loopback(address) || self.own_address() == Some(address)
    }

    fn route(&self, destination: Address) -> Result<Hop, Error> {
        if self.is_own(destination) {
            return Ok(Hop::Loopback);
        }
        let network = self.settings.network.filter(|_| self.has_link()).ok_or(Error::NoNetwork)?;
        if network.is_broadcast(destination) {
            return Ok(Hop::Broadcast);
        }
        if network.has_place_for(destination) {
            return Ok(Hop::Machine(destination));
        }
        let gateway = self
            .settings
            .gateway
            .filter(|_| is_host(destination) && !network.contains(destination));
        gateway.map(Hop::Machine).ok_or(Error::Unreachable)
    }

    /// The address that a packet to `destination` comes from if its sender has chosen none.
    fn source_for(&self, destination: Address) -> Address {
        if is_loopback(destination) {
            return LOOPBACK;
        }
        self.own_address().unwrap_or(UNSPECIFIED)
    }

    /// Throws away packets for the card.
    fn discard_outgoing(&mut self, is_unwanted: impl Fn(Owner) -> bool) {
        let changes = &mut self.changes;
        self.outbox.discard(|entry| {
            let is_unwanted = entry.hop != Hop::Loopback && is_unwanted(entry.owner);
            if let (true, Owner::Socket(index)) = (is_unwanted, entry.owner) {
                changes.datagrams.insert(index);
            }
            is_unwanted
        });
    }
}
