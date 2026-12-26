//! Sockets between programs of the same machine, which has no network card.

pub mod arguments;
pub mod behavior;
pub mod waiting;

use crate::program::NONE;
use crate::stream::Stream;
use abi::limits::BACKLOG;
use abi::{
    Address, Call, DatagramKind, Error, NAME_SERVERS, NetworkMode, RawNetworkConfiguration,
    RawNetworkStatus, SocketAddress,
};
use alloc::vec::Vec;
use core::time::Duration;
use user::files::File;
use user::network::{Connection, Datagram, Listener, configure, resolve, status};
use user::process::WaitLimit;
use user::system::{self, call};

const LOOPBACK: Address = [127, 0, 0, 1];
/// What the card has while [`name_server`] is there.
const OWN_ADDRESS: Address = [10, 9, 0, 1];
const NAME_SERVER_PORT: u16 = 53;
/// With port 0 the kernel chooses one.
const ANY: SocketAddress = SocketAddress::new([0; 4], 0);
const AT_ONCE: WaitLimit = WaitLimit::AtMost(Duration::ZERO);

fn port_of(addresses: Result<abi::RawSocketAddresses, Error>) -> u16 {
    let local = addresses.expect("the socket is open").local;
    SocketAddress::from_bits(local).expect("the kernel writes only valid addresses").port
}

fn at(port: u16) -> SocketAddress {
    SocketAddress::new(LOOPBACK, port)
}

fn listen(backlog: usize) -> (Listener, SocketAddress) {
    let listener = Listener::open(ANY, backlog).expect("a listener is free");
    let address = at(port_of(listener.addresses()));
    (listener, address)
}

/// Both ends of a new connection. The first is the one that opened it.
fn pair(listener: &Listener, address: SocketAddress) -> [Connection; 2] {
    let client = Connection::open(address, WaitLimit::Forever).expect("the listener is there");
    let (server, _) = listener.accept().expect("the connection waits");
    [client, server]
}

fn udp() -> (Datagram, SocketAddress) {
    let socket = Datagram::open(DatagramKind::Udp, ANY).expect("a socket is free");
    let address = at(port_of(socket.addresses()));
    (socket, address)
}

fn counts() -> RawNetworkStatus {
    status().expect("the status can be read")
}

/// Gives the card an address and makes this program the name server.
fn name_server() -> Datagram {
    let mut name_servers = [Address::default(); NAME_SERVERS];
    name_servers[0] = OWN_ADDRESS;
    let configuration = RawNetworkConfiguration {
        mode: NetworkMode::Static as u32,
        prefix_length: 24,
        address: OWN_ADDRESS,
        gateway: Address::default(),
        name_servers,
    };
    configure(&configuration).expect("the configuration is valid");
    let local = SocketAddress::new(OWN_ADDRESS, NAME_SERVER_PORT);
    Datagram::open(DatagramKind::Udp, local).expect("the port is free")
}

fn stream(socket: &File) -> [u32; 3] {
    [socket.descriptor() as u32, NONE, NONE]
}

/// The roles that wait, for a descriptor that a scenario shares as the first one or for a port.
pub fn play(role: &str, port: u64) -> Result<(), Error> {
    let mut address = [0; SocketAddress::BYTES];
    let pointer = address.as_mut_ptr() as u64;
    match role {
        "network-connect" => Connection::open(at(port as u16), WaitLimit::Forever).map(drop),
        // SAFETY: the kernel writes only to `address`, which is used for nothing else.
        "network-accept" => unsafe { call(Call::Accept, [0, pointer]) }.map(drop),
        "network-receive" => {
            let mut data = [0; 16];
            let arguments = [0, data.as_mut_ptr() as u64, data.len() as u64, pointer];
            // SAFETY: as above, and the same holds for `data`.
            unsafe { call(Call::ReceiveFrom, arguments) }.map(drop)
        }
        "network-resolve" => resolve("nobody.answers", WaitLimit::Forever).map(drop),
        "network-greet" => {
            system::sleep(Duration::from_millis(port));
            Stream(1).write_all(b"hello")
        }
        "network-hoard" => hoard(port as usize),
        "network-fill" => fill_backlog(port as u16),
        _ => panic!("unknown role {role}"),
    }
}

/// Opens pairs of connections until that many are there or the kernel gives no more, says how many
/// there are, and keeps them.
fn hoard(most: usize) -> Result<(), Error> {
    let (listener, address) = listen(1);
    let mut held = Vec::new();
    while held.len() < most {
        match Connection::open(address, WaitLimit::Forever) {
            Ok(client) => held.push([client, listener.accept()?.0]),
            Err(Error::LimitReached) => break,
            Err(error) => return Err(error),
        }
    }
    Stream(1).write_all(&[held.len() as u8])?;
    loop {
        system::sleep(Duration::from_secs(1000));
    }
}

/// Fills the backlog of a listener, says how many that took, and keeps them.
fn fill_backlog(port: u16) -> Result<(), Error> {
    let held: Vec<_> = (0..BACKLOG)
        .map(|_| Connection::open(at(port), WaitLimit::Forever))
        .collect::<Result<_, _>>()?;
    Stream(1).write_all(&[held.len() as u8])?;
    loop {
        system::sleep(Duration::from_secs(1000));
    }
}
