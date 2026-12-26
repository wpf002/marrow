//! What the calls of the network promise: limits, waits, ports, and sockets that several programs
//! have.

use super::{ANY, AT_ONCE, at, counts, listen, name_server, pair, stream, udp};
use crate::program::{NONE, SUCCESS, expect_end, start};
use abi::limits::{BACKLOG, CONNECTIONS, DATAGRAM_SOCKETS, LISTENERS, OPEN_FILES};
use abi::{
    DatagramKind, Error, ExitStatus, FileKind, NetworkMode, RawNetworkConfiguration, SocketAddress,
};
use alloc::format;
use alloc::vec::Vec;
use core::time::Duration;
use user::network::{Connection, Datagram, Listener, configure, resolve};
use user::process::{Pipe, WaitLimit, terminate};
use user::system;

pub fn run() {
    connections_carry_data();
    ports_belong_to_one_socket();
    waits_end_in_time();
    names_are_resolved();
    echoes_come_back();
    children_share_sockets();
    sockets_run_out();
    connections_run_out();
    a_lost_address_ends_connections();
}

fn connections_carry_data() {
    let (listener, address) = listen(4);
    let [client, server] = pair(&listener, address);
    let [own, other] = [&client, &server].map(|end| end.addresses().expect("it is open"));
    assert_eq!((own.local, own.peer), (other.peer, other.local));
    assert_eq!(own.peer, address.to_bits());
    assert_eq!(client.stream().status().map(|status| status.kind), Ok(FileKind::Socket));
    client.stream().write_all(b"question").expect("there is room");
    client.shut_down().expect("it is open");
    let mut data = [0; 20];
    assert_eq!(server.stream().read(&mut data), Ok(8));
    assert_eq!(server.stream().read(&mut data), Ok(0));
    // The other direction goes on.
    server.stream().write_all(b"answer").expect("there is room");
    drop(server);
    assert_eq!(client.stream().read_all(&mut data), Ok(6));
    assert_eq!(&data[..6], b"answer");
    assert_eq!(client.stream().write_all(b"x"), Err(Error::BrokenPipe));

    // An end that is closed with unread data gives up the connection.
    let [client, server] = pair(&listener, address);
    client.stream().write_all(b"unread").expect("there is room");
    system::sleep(Duration::from_millis(50));
    drop(server);
    assert_eq!(client.stream().read(&mut data), Err(Error::ConnectionReset));
    drop(listener);
    let refused = Connection::open(address, WaitLimit::Forever);
    assert_eq!(refused.map(drop), Err(Error::ConnectionRefused));
}

fn ports_belong_to_one_socket() {
    let (listener, address) = listen(1);
    for local in [address, SocketAddress::new([0; 4], address.port)] {
        assert_eq!(Listener::open(local, 1).map(drop), Err(Error::AddressInUse));
    }
    let same_number = Datagram::open(DatagramKind::Udp, address).expect("UDP has its own ports");
    for local in [address, SocketAddress::new([0; 4], address.port)] {
        let second = Datagram::open(DatagramKind::Udp, local);
        assert_eq!(second.map(drop), Err(Error::AddressInUse));
    }
    drop((listener, same_number));
    drop(Listener::open(address, 1).expect("the port is free again"));
    drop(Datagram::open(DatagramKind::Udp, address).expect("the port is free again"));
}

/// Checks that a call gives up after about as long as it should.
fn takes(limit: Duration, wait: impl FnOnce() -> Result<(), Error>) {
    const TOLERANCE: Duration = Duration::from_millis(60);
    let begin = system::clock();
    assert_eq!(wait(), Err(Error::TimedOut));
    let elapsed = system::clock() - begin;
    assert!(elapsed >= limit && elapsed < limit + TOLERANCE, "{limit:?} took {elapsed:?}");
}

fn waits_end_in_time() {
    const SHORT: Duration = Duration::from_millis(150);
    const LONGEST: Duration = Duration::from_nanos(u64::MAX - 1);
    let (listener, address) = listen(1);
    let [client, server] = pair(&listener, address);
    let (socket, own) = udp();
    let servers = name_server();
    let full = Connection::open(address, WaitLimit::Forever).expect("one can wait");
    let mut data = [0; 10];
    for limit in [Duration::ZERO, SHORT] {
        let wait = WaitLimit::AtMost(limit);
        listener.set_timeout(wait).expect("it is open");
        client.set_timeout(wait).expect("it is open");
        socket.set_timeout(wait).expect("it is open");
        takes(limit, || Connection::open(address, wait).map(drop));
        takes(limit, || client.stream().read(&mut data).map(drop));
        takes(limit, || socket.receive_from(&mut data).map(drop));
        takes(limit, || resolve("nobody.answers", wait).map(drop));
    }
    drop((full, servers));
    configure(&RawNetworkConfiguration::default()).expect("no network is a valid one");
    // A write queues what fits. Then it waits for room, and the time counts for each call.
    let mut written = 0;
    let error = loop {
        match client.stream().write(&[1; 5000]) {
            Ok(count) => written += count,
            Err(error) => break error,
        }
    };
    assert_eq!(error, Error::TimedOut);
    let mut rest = written;
    let mut buffer = [0; 5000];
    while rest > 0 {
        rest -= server.stream().read(&mut buffer).expect("all of it arrives");
    }
    // What comes in time ends a wait, also one that could take centuries or for ever.
    for limit in [WaitLimit::AtMost(LONGEST), WaitLimit::Forever] {
        client.set_timeout(limit).expect("it is open");
        let greeter = start(&["network-greet", "100"], [NONE, own_stream(&server), NONE]);
        assert_eq!(client.stream().read(&mut data), Ok(5));
        expect_end(greeter, SUCCESS);
        listener.set_timeout(limit).expect("it is open");
        // The one that filled the backlog is still there, although its other end is closed.
        drop(listener.accept().expect("one waits"));
        drop(Connection::open(address, limit).expect("there is room again"));
        socket.set_timeout(limit).expect("it is open");
        socket.send_to(b"x", own).expect("there is room");
        assert_eq!(socket.receive_from(&mut data), Ok((1, own)));
    }
}

fn own_stream(connection: &Connection) -> u32 {
    connection.stream().descriptor() as u32
}

fn own_listener(listener: &Listener) -> SocketAddress {
    at(super::port_of(listener.addresses()))
}

/// Answers one question for an A record with 1.2.3.4.
fn answer(server: &Datagram) {
    const HEADER_BYTES: usize = 12;
    let mut message = [0; 512];
    let (length, client) = server.receive_from(&mut message).expect("a question comes");
    message[2] = 0x81;
    message[3] = 0x80;
    message[7] = 1;
    // The name of the question, an A record of the Internet for a minute, and the address.
    let record = [0xc0, HEADER_BYTES as u8, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 1, 2, 3, 4];
    message[length..length + record.len()].copy_from_slice(&record);
    server.send_to(&message[..length + record.len()], client).expect("there is room");
}

fn names_are_resolved() {
    for (name, address) in [("10.1.2.3", [10, 1, 2, 3]), ("LocalHost", [127, 0, 0, 1])] {
        assert_eq!(resolve(name, AT_ONCE).map(|found| found.first()), Ok(address));
    }
    let without_server = resolve("store.marrow", WaitLimit::Forever);
    assert_eq!(without_server.map(|found| found.first()), Err(Error::NoNetwork));
    let server = name_server();
    let resolver = start(&["network-resolve", "0"], [NONE; 3]);
    answer(&server);
    expect_end(resolver, SUCCESS);
    // The kernel has kept the answer.
    let found = resolve("NOBODY.answers.", AT_ONCE).expect("it is known");
    assert_eq!(found.all(), [[1, 2, 3, 4]]);
    drop(server);
    configure(&RawNetworkConfiguration::default()).expect("no network is a valid one");
}

fn echoes_come_back() {
    let socket = Datagram::open(DatagramKind::Echo, ANY).expect("a socket is free");
    let mut data = [0; 10];
    for number in [0, 1, u16::MAX] {
        socket.send_to(b"ping", at(number)).expect("there is room");
        assert_eq!(socket.receive_from(&mut data), Ok((4, at(number))));
        assert_eq!(&data[..4], b"ping");
    }
}

fn children_share_sockets() {
    let (listener, address) = listen(4);
    let [client, server] = pair(&listener, address);
    let [reader, _, _] = stream(server.stream());
    let echo = start(&["copy"], [reader, reader, NONE]);
    // The connection stays open for the child alone.
    drop(server);
    client.stream().write_all(b"to the child").expect("there is room");
    client.shut_down().expect("it is open");
    let mut data = [0; 20];
    assert_eq!(client.stream().read_all(&mut data), Ok(12));
    assert_eq!(&data[..12], b"to the child");
    expect_end(echo, SUCCESS);

    // The time limit counts for all that share a socket.
    listener.set_timeout(AT_ONCE).expect("it is open");
    let hasty = start(&["network-accept", "0"], stream(listener.file()));
    expect_end(hasty, crate::program::failed_with(Error::TimedOut));
    listener.set_timeout(WaitLimit::Forever).expect("it is open");
    let children = [(); 3].map(|()| start(&["network-accept", "0"], stream(listener.file())));
    system::sleep(Duration::from_millis(50));
    // Each connection wakes them all, and one gets it.
    let clients =
        [(); 3].map(|()| Connection::open(address, WaitLimit::Forever).expect("they wait"));
    children.into_iter().for_each(|child| expect_end(child, SUCCESS));
    for client in clients {
        assert_eq!(client.stream().read(&mut data), Ok(0));
    }
    // A listener lives as long as the last program that has it.
    let child = start(&["network-accept", "0"], stream(listener.file()));
    drop(listener);
    drop(Connection::open(address, WaitLimit::Forever).expect("the child still listens"));
    expect_end(child, SUCCESS);
    let refused = Connection::open(address, WaitLimit::Forever);
    assert_eq!(refused.map(drop), Err(Error::ConnectionRefused));
}

fn sockets_run_out() {
    let listeners: Vec<_> = (0..LISTENERS).map(|_| listen(1)).collect();
    assert_eq!(Listener::open(ANY, 1).map(drop), Err(Error::LimitReached));
    drop(listeners);
    let sockets: Vec<_> = (0..OPEN_FILES).map(|_| udp()).collect();
    // The system has room for more, but this program hasn't. Nothing is opened that it can't have.
    const { assert!(OPEN_FILES <= DATAGRAM_SOCKETS) };
    assert_eq!(Listener::open(ANY, 1).map(drop), Err(Error::LimitReached));
    assert_eq!(counts().listeners, 0);
    drop(sockets);

    // A connection that finds no descriptor waits on.
    let (listener, address) = listen(1);
    let client = Connection::open(address, WaitLimit::Forever).expect("one can wait");
    let mut fillers: Vec<_> = (0..OPEN_FILES - 2).map(|_| udp()).collect();
    assert_eq!(listener.accept().map(drop), Err(Error::LimitReached));
    fillers.pop();
    drop(listener.accept().expect("the connection still waits"));
    drop(client);
}

/// Every connection of this machine to itself needs two places.
fn connections_run_out() {
    const PER_CHILD: usize = BACKLOG;
    let listeners: Vec<_> = (0..CONNECTIONS / 2 / PER_CHILD).map(|_| listen(BACKLOG)).collect();
    let pipe = Pipe::new().expect("a pipe is free");
    let mut children = Vec::new();
    for (_, address) in &listeners {
        let role = ["network-fill", &format!("{}", address.port)];
        children.push(start(&role, [NONE, pipe.writer.descriptor() as u32, NONE]));
        let mut count = [0];
        assert_eq!(pipe.reader.read(&mut count), Ok(1));
        assert_eq!(usize::from(count[0]), PER_CHILD);
    }
    assert_eq!(counts().connections as usize, CONNECTIONS);
    let (_, address) = &listeners[0];
    let one_more = Connection::open(*address, WaitLimit::Forever);
    assert_eq!(one_more.map(drop), Err(Error::LimitReached));
    for child in children {
        terminate(child).expect("it is a child");
        expect_end(child, ExitStatus::Terminated);
    }
}

fn a_lost_address_ends_connections() {
    drop(name_server());
    let (listener, _) = listen(4);
    let own = SocketAddress::new(super::OWN_ADDRESS, own_listener(&listener).port);
    let [client, server] = pair(&listener, own);
    let reader = start(&["read"], stream(server.stream()));
    system::sleep(Duration::from_millis(50));
    let off = RawNetworkConfiguration { mode: NetworkMode::Off as u32, ..Default::default() };
    configure(&off).expect("it is valid");
    expect_end(reader, crate::program::failed_with(Error::Unreachable));
    assert_eq!(client.stream().read(&mut [0; 10]), Err(Error::Unreachable));
    // One for all addresses goes on with those that are left.
    drop(pair(&listener, own_listener(&listener)));
}
