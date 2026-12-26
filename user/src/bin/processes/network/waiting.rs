//! Many programs that wait for the network in every call that can: what they leave when they are ended,
//! and what they cost while they wait.

use super::{counts, listen, name_server, pair, stream, udp};
use crate::program::{NONE, command, expect_end, start};
use abi::limits::USER_CONNECTIONS;
use abi::{Error, ExitStatus, RawNetworkConfiguration};
use alloc::format;
use alloc::vec::Vec;
use core::time::Duration;
use user::network::{Connection, Datagram, Listener, configure, resolve};
use user::process::{Pipe, Session, WaitLimit, terminate};
use user::system;

const WAITING_CALLS: usize = 6;

/// Programs that wait, each in another call, and the sockets that keep them waiting.
struct Waiters {
    children: [u64; WAITING_CALLS],
    _listeners: [Listener; 2],
    _connections: [Connection; 3],
    _sockets: [Datagram; 2],
}

impl Waiters {
    fn start() -> Self {
        let name_server = name_server();
        let (listener, address) = listen(1);
        let [client, server] = pair(&listener, address);
        let (full, full_address) = listen(1);
        let in_backlog = Connection::open(full_address, WaitLimit::Forever).expect("one can wait");
        let (socket, _) = udp();
        let children = [
            start(&["network-connect", &format!("{}", full_address.port)], [NONE; 3]),
            start(&["network-accept", "0"], stream(listener.file())),
            start(&["network-receive", "0"], stream(socket.file())),
            start(&["network-resolve", "0"], [NONE; 3]),
            start(&["read"], stream(client.stream())),
            // Nobody reads what this one writes.
            start(&["flood"], [NONE, client.stream().descriptor() as u32, NONE]),
        ];
        Self {
            children,
            _listeners: [listener, full],
            _connections: [client, server, in_backlog],
            _sockets: [socket, name_server],
        }
    }

    fn end(self) {
        for child in self.children {
            terminate(child).expect("it still waits");
        }
        for child in self.children {
            expect_end(child, ExitStatus::Terminated);
        }
    }
}

pub fn leave_nothing() {
    a_user_leaves_connections_for_others();
    const ROUNDS: u64 = 25;
    let mut opened = 0;
    for round in 0..ROUNDS {
        opened += use_connections();
        fail_to_connect();
        let waiters = Waiters::start();
        // At first some of them are still on their way.
        system::sleep(Duration::from_millis(round * 4));
        if round % 2 == 0 {
            waiters.end();
        } else {
            end_after_their_sockets(waiters);
        }
    }
    configure(&RawNetworkConfiguration::default()).expect("no network is a valid one");
    user::log!("opened {opened} connections");
    wait_for_the_last_connection();
    let left = counts();
    assert_eq!((left.listeners, left.datagram_sockets, left.half_open), (0, 0, 0));
}

/// Two programs of one user open as many connections as they can, and the system still gets some.
fn a_user_leaves_connections_for_others() {
    const USER: u32 = 1000;
    // Each pair has both of its ends on this machine.
    const FIRST_PAIRS: usize = 14;
    const REST: usize = USER_CONNECTIONS / 2 - FIRST_PAIRS;
    let mut children = Vec::new();
    for expected in [FIRST_PAIRS, REST] {
        let pipe = Pipe::new().expect("a pipe is free");
        let streams = [NONE, pipe.writer.descriptor() as u32, NONE];
        let most = format!("{FIRST_PAIRS}");
        let role = ["network-hoard", most.as_str()];
        let child = command(&role, streams).user(USER).session(Session::New).start();
        children.push(child.expect("the system can choose the user"));
        drop(pipe.writer);
        let mut opened = [0];
        assert_eq!(pipe.reader.read(&mut opened), Ok(1));
        assert_eq!(usize::from(opened[0]), expected, "pairs of connections");
    }
    let (listener, address) = listen(1);
    drop(pair(&listener, address));
    for child in children {
        terminate(child).expect("it still has them");
        expect_end(child, ExitStatus::Terminated);
    }
}

/// The children hold the last references to some of the sockets.
fn end_after_their_sockets(waiters: Waiters) {
    let children = waiters.children;
    drop(waiters);
    for child in children {
        // Some calls have failed, because the other end of their connection is gone.
        let result = terminate(child);
        assert!(matches!(result, Ok(()) | Err(Error::NoSuchProcess)), "{result:?}");
    }
    for child in children {
        user::process::wait(child).expect("it is a child");
    }
}

/// Returns how many connections were opened.
fn use_connections() -> u32 {
    const PAIRS: u32 = 8;
    let (listener, address) = listen(PAIRS as usize);
    for number in 0..PAIRS {
        let [client, server] = pair(&listener, address);
        client.stream().write_all(&[number as u8; 3000]).expect("there is room");
        // Every second one is given up with unread data.
        if number % 2 == 0 {
            drop(client);
            let mut data = [0; 4000];
            assert_eq!(server.stream().read_all(&mut data), Ok(3000));
        }
    }
    // These are never accepted.
    for _ in 0..PAIRS {
        drop(Connection::open(address, WaitLimit::Forever).expect("one more can wait"));
    }
    2 * PAIRS
}

fn fail_to_connect() {
    let (listener, address) = listen(1);
    let _waiting = Connection::open(address, WaitLimit::Forever).expect("one can wait");
    let short = WaitLimit::AtMost(Duration::from_millis(5));
    assert_eq!(Connection::open(address, short).map(drop), Err(Error::TimedOut));
    drop(listener);
    let refused = Connection::open(address, WaitLimit::Forever);
    assert_eq!(refused.map(drop), Err(Error::ConnectionRefused));
    let _server = name_server();
    assert_eq!(resolve("never.answered", short).map(|_| ()), Err(Error::TimedOut));
}

/// The kernel remembers a connection for a minute after its end.
fn wait_for_the_last_connection() {
    const LONGEST: Duration = Duration::from_secs(75);
    let end = system::clock() + LONGEST;
    while counts().connections > 0 {
        assert!(system::clock() < end, "{} connections are left", counts().connections);
        system::sleep(Duration::from_secs(1));
    }
}

/// How often this program can read the clock in a while.
fn measure() -> u64 {
    const DURATION: Duration = Duration::from_secs(2);
    let end = system::clock() + DURATION;
    let mut count = 0;
    while system::clock() < end {
        count += 1;
    }
    count
}

pub fn cost_nothing() {
    const LEAST_PERCENT: u64 = 98;
    const TIME_TO_SETTLE: Duration = Duration::from_secs(1);
    let alone = measure();
    let waiters = Waiters::start();
    system::sleep(TIME_TO_SETTLE);
    let beside = measure();
    let percent = beside * 100 / alone;
    user::log!("beside waiting programs: {percent} % of {alone} steps");
    waiters.end();
    assert!(percent >= LEAST_PERCENT, "waiting for the network costs time");
}
