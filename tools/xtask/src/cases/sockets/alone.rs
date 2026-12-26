//! Machines without a network, where programs still reach each other.

use super::{NETDEV_ID, VIRTIO, network_case};
use crate::cases::TestCase;
use crate::guest::Guest;
use crate::guest::session::Session;
use crate::network_peer::NetworkPeer;
use crate::rig::Rig;

pub const ALL: &[TestCase] = &[
    network_case("net-none", |_| Ok(Box::new(NoCard))),
    network_case("net-silent", |_| Ok(Box::new(SilentCable(NetworkPeer::new()?)))),
];

/// The other program of the pipeline has to listen first.
const CLIENT_SCRIPT: [&str; 2] =
    ["echo sleep 0.5 > /client", "echo 'connect -r 127.0.0.1 7' >> /client"];

fn exercise_loopback(session: &mut Session, guest: &mut Guest) -> Result<(), String> {
    session.command(guest, "ping -c 2 -i 0 127.0.0.1", &["2 sent, 2 received"])?;
    session.command(guest, "lookup localhost", &["localhost: 127.0.0.1"])?;
    session.command(guest, "connect 127.0.0.1 9", &["connect: 127.0.0.1: connection refused"])?;
    for line in CLIENT_SCRIPT {
        session.command(guest, line, &[])?;
    }
    session.command(guest, "serve -n 1 7 cat /bin/sh | sh /client > /arrived", &[])?;
    let mut counts = |path: &str| {
        let output = session.command(guest, &format!("wc {path}"), &[])?;
        let numbers = output.split_whitespace().filter_map(|word| word.parse::<u32>().ok());
        Ok::<_, String>(numbers.collect::<Vec<_>>())
    };
    let (expected, actual) = (counts("/bin/sh")?, counts("/arrived")?);
    if expected.len() == 3 && actual == expected {
        Ok(())
    } else {
        Err(format!("lines, words and bytes are {actual:?}, not {expected:?}"))
    }
}

struct NoCard;

impl Rig for NoCard {
    fn arguments(&self) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }

    fn exercise(&mut self, guest: &mut Guest) -> Result<(), String> {
        let mut session = Session::start(guest)?;
        session.command(guest, "network", &["Card:         none", "Address:      none"])?;
        session.command(guest, "ping 10.0.2.2", &["ping: 10.0.2.2: no network"])?;
        session.command(guest, "lookup example.test", &["no network"])?;
        session.command(guest, "connect 10.0.2.2 80", &["no network"])?;
        exercise_loopback(&mut session, guest)
    }
}

/// Nobody answers at the other end.
struct SilentCable(NetworkPeer);

impl Rig for SilentCable {
    fn arguments(&self) -> Result<Vec<String>, String> {
        let device = format!("{VIRTIO},netdev={NETDEV_ID}");
        Ok(vec!["-netdev".to_owned(), self.0.netdev(NETDEV_ID), "-device".to_owned(), device])
    }

    fn exercise(&mut self, guest: &mut Guest) -> Result<(), String> {
        let mut session = Session::start(guest)?;
        session.command(guest, "network", &["looking for a server", "Address:      none"])?;
        session.command(guest, "network static 10.0.2.9/24 10.0.2.2 10.0.2.3", &[])?;
        guest.wait_for_line("[info] net0: 10.0.2.9/24, gateway 10.0.2.2, set by hand")?;
        session.command(guest, "network", &["Address:      10.0.2.9/24", "static"])?;
        session.command(guest, "ping -c 1 10.0.2.9", &["1 sent, 1 received"])?;
        exercise_loopback(&mut session, guest)?;
        session.command(guest, "network off", &[])?;
        guest.wait_for_line("[info] net0: no address any more")
    }
}
