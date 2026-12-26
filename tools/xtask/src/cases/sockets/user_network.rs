//! The network that QEMU makes itself, where the other end of a connection is a socket of the host.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use super::{E1000E, NETDEV_ID, VIRTIO, compare, contents, network_case};
use crate::cases::TestCase;
use crate::guest::Guest;
use crate::guest::session::Session;
use crate::rig::Rig;

const LEASE_LINE: &str = "[info] net0: 10.0.2.15/24, gateway 10.0.2.2, from DHCP";
const TIME_LIMIT: Duration = Duration::from_secs(60);
const RETRY_INTERVAL: Duration = Duration::from_millis(200);
const SERVED_PORT: u16 = 80;

pub const ALL: &[TestCase] = &[
    network_case("net-user-virtio", |_| UserNetwork::build(VIRTIO)),
    network_case("net-user-e1000e", |_| UserNetwork::build(E1000E)),
    TestCase {
        cpu: "max,rdrand=off,rdseed=off",
        warnings: &["[warning] the CPU has no random numbers"],
        ..network_case("net-without-random", |_| UserNetwork::build(VIRTIO))
    },
];

struct UserNetwork {
    card: &'static str,
    /// Where the guest finds the host.
    host: TcpListener,
    /// Leads to the guest's [`SERVED_PORT`].
    forwarded_port: u16,
}

fn listen() -> Result<(TcpListener, u16), String> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0));
    let bound = listener.and_then(|listener| {
        let port = listener.local_addr()?.port();
        Ok((listener, port))
    });
    bound.map_err(|error| format!("no port on the host: {error}"))
}

impl UserNetwork {
    fn build(card: &'static str) -> Result<Box<dyn Rig>, String> {
        let (host, _) = listen()?;
        // QEMU can't choose a port itself, so it gets one that was free a moment ago.
        let (_, forwarded_port) = listen()?;
        Ok(Box::new(Self { card, host, forwarded_port }))
    }
}

impl Rig for UserNetwork {
    fn arguments(&self) -> Result<Vec<String>, String> {
        let forward = format!("hostfwd=tcp:127.0.0.1:{}-:{SERVED_PORT}", self.forwarded_port);
        let netdev = format!("user,id={NETDEV_ID},{forward}");
        let device = format!("{},netdev={NETDEV_ID}", self.card);
        Ok(vec!["-netdev".to_owned(), netdev, "-device".to_owned(), device])
    }

    fn exercise(&mut self, guest: &mut Guest) -> Result<(), String> {
        let mut session = Session::start_beside_log(guest, LEASE_LINE)?;
        session.command(guest, "ping -c 2 -i 0.1 10.0.2.2", &["2 sent, 2 received"])?;
        session.command(guest, "network", &["Address:      10.0.2.15/24", "DHCP, bound"])?;
        let port = self.host.local_addr().map_err(|error| error.to_string())?.port();
        let download = contents(1);
        let listener = &self.host;
        thread::scope(|scope| {
            let sender = scope.spawn(|| send_and_close(listener, &download));
            session.command(guest, &format!("connect -r 10.0.2.2 {port} > /download"), &[])?;
            join(sender)
        })?;
        let sent_back = thread::scope(|scope| {
            let receiver = scope.spawn(|| receive_all(listener));
            session.command(guest, &format!("cat /download | connect 10.0.2.2 {port}"), &[])?;
            join(receiver)
        })?;
        compare("the file from the guest", &sent_back, &download)?;
        let port = self.forwarded_port;
        let served = thread::scope(|scope| {
            let client = scope.spawn(move || fetch(port));
            // A connection from before the program listens is refused and doesn't count.
            session.command(guest, &format!("serve -n 1 {SERVED_PORT} cat /download"), &[])?;
            join(client)
        })?;
        compare("the file that the guest served", &served, &download)
    }
}

fn join<T>(thread: thread::ScopedJoinHandle<Result<T, String>>) -> Result<T, String> {
    thread.join().map_err(|_| "a thread of the host panicked".to_owned())?
}

fn accept(listener: &TcpListener) -> std::io::Result<TcpStream> {
    let (connection, _) = listener.accept()?;
    connection.set_read_timeout(Some(TIME_LIMIT))?;
    connection.set_write_timeout(Some(TIME_LIMIT))?;
    Ok(connection)
}

fn send_and_close(listener: &TcpListener, data: &[u8]) -> Result<(), String> {
    let send = || {
        let mut connection = accept(listener)?;
        connection.write_all(data)?;
        connection.shutdown(Shutdown::Write)?;
        connection.read_to_end(&mut Vec::new())
    };
    send().map(drop).map_err(|error| format!("cannot send to the guest: {error}"))
}

fn receive_all(listener: &TcpListener) -> Result<Vec<u8>, String> {
    let receive = || {
        let mut data = Vec::new();
        accept(listener)?.read_to_end(&mut data)?;
        Ok(data)
    };
    receive().map_err(|error: std::io::Error| format!("cannot receive from the guest: {error}"))
}

/// QEMU accepts at once and closes again if the guest refuses, so an empty answer is tried again.
fn fetch(port: u16) -> Result<Vec<u8>, String> {
    let start = Instant::now();
    while start.elapsed() < TIME_LIMIT {
        let mut data = Vec::new();
        let result = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).and_then(|mut connection| {
            connection.set_read_timeout(Some(TIME_LIMIT))?;
            connection.read_to_end(&mut data)
        });
        if result.is_ok() && !data.is_empty() {
            return Ok(data);
        }
        thread::sleep(RETRY_INTERVAL);
    }
    Err("the guest serves nothing".to_owned())
}
