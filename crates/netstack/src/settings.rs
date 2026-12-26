//! The addresses that a card works with, from the program that sets them or from DHCP.

use abi::{Address, NAME_SERVERS, RawNetworkConfiguration};

use crate::ipv4::Network;
use crate::wire::{UNSPECIFIED, is_host, is_loopback};

/// The addresses that the card works with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Settings {
    pub network: Option<Network>,
    pub gateway: Option<Address>,
    /// Zeros in the places that aren't used, which are the last ones.
    pub name_servers: [Address; NAME_SERVERS],
}

/// `None` if the configuration can't work.
pub(crate) fn static_settings(configuration: &RawNetworkConfiguration) -> Option<Settings> {
    let RawNetworkConfiguration { prefix_length, address, gateway, name_servers, .. } =
        *configuration;
    if !(1..=30).contains(&prefix_length) {
        return None;
    }
    let network = Network { address, prefix_length };
    let has_valid_address = is_host(address) && network.has_place_for(address);
    let gateway = (gateway != UNSPECIFIED).then_some(gateway);
    let has_valid_gateway =
        gateway.is_none_or(|gateway| gateway != address && network.has_place_for(gateway));
    let mut servers = [UNSPECIFIED; NAME_SERVERS];
    let used = name_servers.into_iter().filter(|server| *server != UNSPECIFIED);
    for (place, server) in servers.iter_mut().zip(used) {
        if !is_host(server) && !is_loopback(server) || network.is_broadcast(server) {
            return None;
        }
        *place = server;
    }
    (has_valid_address && has_valid_gateway).then_some(Settings {
        network: Some(network),
        gateway,
        name_servers: servers,
    })
}
