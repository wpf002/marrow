//! The network protocols of MarrowOS: Ethernet, ARP, IPv4, ICMP, UDP, TCP, DHCP and DNS.
//!
//! Nothing here does input or output, starts threads or reads a clock. Each call gets the time,
//! frames go in and come out as bytes, and random numbers come from a seed. All memory is allocated
//! when the [`Stack`] is made, whatever arrives later.
#![no_std]

extern crate alloc;

mod arp;
mod changes;
mod checksum;
mod datagram;
mod dhcp;
mod dns;
mod ethernet;
mod icmp;
mod ipv4;
mod outbox;
mod random;
mod rate;
mod settings;
mod stack;
mod tcp;
mod udp;
mod wire;

pub use changes::Changes;
pub use dns::{QUERIES, ResolvedAddresses};
pub use stack::{ConnectionId, DatagramId, ListenerId, QueryId, Stack};
pub use tcp::Step;

/// A frame with a full packet of IPv4, without its checksum.
pub const LARGEST_FRAME: usize = ethernet::HEADER_BYTES + ipv4::LARGEST_PACKET;
