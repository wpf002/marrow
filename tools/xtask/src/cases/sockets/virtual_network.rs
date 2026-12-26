//! The network of the virtual host, which can fail, lose frames and forge them.

use std::thread;
use std::time::{Duration, Instant};

use super::{E1000E, NETDEV_ID, VIRTIO, compare, contents, join, session_case};
use crate::cases::TestCase;
use crate::guest::Guest;
use crate::guest::session::Session;
use crate::network_peer::NetworkPeer;
use crate::rig::Rig;
use crate::virtual_host::VirtualHost;
use crate::virtual_host::attacker::Attacker;
use crate::virtual_host::services::{DISCOVER, REQUEST, SERVED_NAME};

const CARD_ID: &str = "card";
const LEASE_LINE: &str = "[info] net0: 10.0.3.20/24, gateway 10.0.3.1, from DHCP";
const NO_ADDRESS_LINE: &str = "[info] net0: no address any more";
const FILE_PORT: u16 = 7000;
const ECHO_PORT: u16 = 7;
const NOTHING_OPEN: [&str; 2] =
    ["Connections:  0, 0 half open", "Sockets:      0 listening, 0 for"];

pub const ALL: &[TestCase] = &[
    session_case("net-transfer-virtio", |_| cable(VIRTIO, transfer_all)),
    session_case("net-transfer-e1000e", |_| cable(E1000E, transfer_all)),
    session_case("net-server", |_| cable(VIRTIO, serve_many)),
    session_case("net-link", |_| cable(E1000E, lose_link)),
    session_case("net-lossy", |_| cable(VIRTIO, transfer_with_loss)),
    session_case("net-hostile", |_| cable(VIRTIO, transfer_under_attack)),
    TestCase { is_timed: true, ..session_case("net-flood", |_| cable(E1000E, compute_in_flood)) },
];

type Script = fn(&VirtualHost, &mut Session, &mut Guest) -> Result<(), String>;

struct Cable {
    card: &'static str,
    description: String,
    /// Taken by the host that the case starts.
    peer: Option<NetworkPeer>,
    script: Script,
}

fn cable(card: &'static str, script: Script) -> Result<Box<dyn Rig>, String> {
    let peer = NetworkPeer::new()?;
    let description = peer.netdev(NETDEV_ID);
    Ok(Box::new(Cable { card, description, peer: Some(peer), script }))
}

impl Rig for Cable {
    fn arguments(&self) -> Result<Vec<String>, String> {
        // Without its ROM the firmware has no driver that sends frames of its own.
        let card = format!("{},id={CARD_ID},netdev={NETDEV_ID},romfile=", self.card);
        Ok(vec!["-netdev".to_owned(), self.description.clone(), "-device".to_owned(), card])
    }

    fn exercise(&mut self, guest: &mut Guest) -> Result<(), String> {
        let peer = self.peer.take().ok_or("the case has only one boot")?;
        let host = VirtualHost::start(peer)?;
        let mut session = Session::start_beside_log(guest, LEASE_LINE)?;
        (self.script)(&host, &mut session, guest)
    }
}

/// Sends a file to the guest and lets it send the same back.
fn transfer(
    host: &VirtualHost,
    session: &mut Session,
    guest: &mut Guest,
    file: &[u8],
) -> Result<(), String> {
    let listener = host.listen(FILE_PORT)?;
    thread::scope(|scope| {
        let sender = scope.spawn(|| host.exchange(host.accept(listener)?, file));
        let line = format!("connect -r {SERVED_NAME} {FILE_PORT} > /file");
        session.command(guest, &line, &[])?;
        join(sender)
    })?;
    let returned = thread::scope(|scope| {
        let receiver = scope.spawn(|| host.exchange(host.accept(listener)?, &[]));
        let line = format!("cat /file | connect {SERVED_NAME} {FILE_PORT}");
        session.command(guest, &line, &[])?;
        join(receiver)
    })?;
    host.close_listener(listener);
    compare("the file from the guest", &returned, file)
}

fn transfer_all(
    host: &VirtualHost,
    session: &mut Session,
    guest: &mut Guest,
) -> Result<(), String> {
    const LONGEST_ECHO: usize = 1472;
    let found = format!("{SERVED_NAME}: 10.0.3.1");
    session.command(guest, &format!("lookup {SERVED_NAME}"), &[&found])?;
    let missing = "lookup: missing.marrow.test: unknown name";
    session.command(guest, "lookup missing.marrow.test", &[missing])?;
    session.command(guest, "ping -c 2 -i 0 10.0.3.1", &["2 sent, 2 received"])?;
    for byte_count in [0, 1, 56, LONGEST_ECHO] {
        host.ping(byte_count)?;
    }
    session.command(guest, "ping -c 1 -w 5 10.0.3.77", &["1 sent, 0 received"])?;
    session.command(guest, "connect 10.0.3.1 9", &["connect: 10.0.3.1: connection refused"])?;
    transfer(host, session, guest, &contents(2))
}

fn serve_many(host: &VirtualHost, session: &mut Session, guest: &mut Guest) -> Result<(), String> {
    const ECHOES: u32 = 12;
    const ABORTED: usize = 6;
    const ECHO_BYTES: usize = 50_000;
    session.command(guest, "network", &NOTHING_OPEN)?;
    let line = format!("serve -n {} {ECHO_PORT} cat", ECHOES as usize + ABORTED);
    thread::scope(|scope| {
        let echoes: Vec<_> = (0..ECHOES)
            .map(|seed| {
                scope.spawn(move || {
                    let mut data = contents(seed + 1);
                    data.truncate(ECHO_BYTES + seed as usize);
                    // The side that ends first remembers the connection. Here that is the host.
                    let echo = host.exchange(host.connect(ECHO_PORT)?, &data)?;
                    compare(&format!("echo {seed}"), &echo, &data)
                })
            })
            .collect();
        let aborted: Vec<_> = (0..ABORTED)
            .map(|_| scope.spawn(|| host.connect(ECHO_PORT).and_then(|id| host.abort(id))))
            .collect();
        // If a connection breaks, the guest waits for ever, so what broke it comes first.
        let result = session.command(guest, &line, &[]);
        echoes.into_iter().chain(aborted).try_for_each(join)?;
        result
    })?;
    session.command(guest, "network", &NOTHING_OPEN)?;
    let processes = session.command(guest, "ps", &[])?;
    if processes.contains("cat") { Err(format!("a command is left:\n{processes}")) } else { Ok(()) }
}

fn lose_link(host: &VirtualHost, session: &mut Session, guest: &mut Guest) -> Result<(), String> {
    /// The guest looks at the link once a second.
    const OUTAGE: Duration = Duration::from_secs(3);
    const FRAMES_BEFORE: u64 = 100;
    let file = contents(3);
    let listener = host.listen(FILE_PORT)?;
    let line = format!("connect -r {SERVED_NAME} {FILE_PORT} > /file");
    session.type_line(&line)?;
    let connection = host.accept(listener)?;
    let start = host.with(|state| state.frames_sent());
    let messages = host.with(|state| state.services.dhcp_messages.len());
    thread::scope(|scope| {
        let sender = scope.spawn(|| host.exchange(connection, &file));
        host.wait_until("the start of the file", |state| {
            state.frames_sent() >= start + FRAMES_BEFORE
        })?;
        guest.qmp()?.set_link(CARD_ID, false)?;
        thread::sleep(OUTAGE);
        if sender.is_finished() {
            return Err("the file arrived before the link went down".to_owned());
        }
        guest.qmp()?.set_link(CARD_ID, true)?;
        session.finish_command(guest, &line, &[])?;
        join(sender)
    })?;
    // The guest asks whether it still may have its address, not for a new one.
    host.wait_until("a request for the old address", |state| {
        state.services.dhcp_messages.len() > messages
    })?;
    let messages = host.with(|state| state.services.dhcp_messages.split_off(messages));
    if messages.contains(&DISCOVER) || !messages.contains(&REQUEST) {
        return Err(format!("the messages after the outage have the kinds {messages:?}"));
    }
    let returned = thread::scope(|scope| {
        let receiver = scope.spawn(|| host.exchange(host.accept(listener)?, &[]));
        session.command(guest, &format!("cat /file | connect 10.0.3.1 {FILE_PORT}"), &[])?;
        join(receiver)
    })?;
    compare("the file after the outage", &returned, &file)?;
    lose_lease(host, session, guest)
}

fn lose_lease(host: &VirtualHost, session: &mut Session, guest: &mut Guest) -> Result<(), String> {
    /// The guest takes no lease that is shorter.
    const SHORT_LEASE_SECONDS: u32 = 60;
    host.with(|state| state.services.lease_seconds = SHORT_LEASE_SECONDS);
    session.type_line("network dhcp")?;
    guest.wait_for_lines_with(LEASE_LINE, 2)?;
    host.with(|state| state.services.is_dhcp_silent = true);
    // The first time was when the client began again.
    guest.wait_for_lines_with(NO_ADDRESS_LINE, 2)?;
    host.with(|state| state.services.is_dhcp_silent = false);
    guest.wait_for_lines_with(LEASE_LINE, 3)?;
    host.ping(1)
}

fn transfer_with_loss(
    host: &VirtualHost,
    session: &mut Session,
    guest: &mut Guest,
) -> Result<(), String> {
    const LOST_THOUSANDTHS: u64 = 50;
    const LEAST_LOST: u32 = 30;
    host.with(|state| state.lost_thousandths = LOST_THOUSANDTHS);
    transfer(host, session, guest, &contents(4))?;
    let lost_count = host.with(|state| state.lost_count);
    if lost_count < LEAST_LOST {
        return Err(format!("only {lost_count} frames were lost"));
    }
    Ok(())
}

fn transfer_under_attack(
    host: &VirtualHost,
    session: &mut Session,
    guest: &mut Guest,
) -> Result<(), String> {
    const LEAST_ATTACKS: [u32; 3] = [1, 2, 50];
    const ROUNDS: usize = 20;
    const GARBAGE_FRAMES: usize = 250;
    host.with(|state| state.attacker = Some(Attacker::new()));
    session.command(guest, "network dhcp", &[])?;
    guest.wait_for_lines_with(LEASE_LINE, 2)?;
    let found = format!("{SERVED_NAME}: 10.0.3.1");
    session.command(guest, &format!("lookup {SERVED_NAME}"), &[&found])?;
    transfer(host, session, guest, &contents(5))?;
    for _ in 0..ROUNDS {
        host.send_garbage(GARBAGE_FRAMES);
        host.ping(1)?;
    }
    transfer(host, session, guest, &contents(6))?;
    session.command(guest, "network", &["Address:      10.0.3.20/24", "0 listening, 0 for"])?;
    let counts = host.with(|state| state.attacker.as_ref().map(|attacker| attacker.counts));
    match counts {
        Some(counts) if counts.iter().zip(LEAST_ATTACKS).all(|(count, least)| *count >= least) => {
            Ok(())
        }
        counts => Err(format!("too few attacks: {counts:?}")),
    }
}

/// A flood takes two threads of the kernel to handle, so a program keeps about a third of the CPU.
fn compute_in_flood(
    host: &VirtualHost,
    session: &mut Session,
    guest: &mut Guest,
) -> Result<(), String> {
    const LARGEST_FACTOR: f64 = 5.0;
    const LEAST_FRAMES: u64 = 20_000;
    let file = contents(7);
    transfer(host, session, guest, &file)?;
    let mut compute = |guest: &mut Guest| {
        let start = Instant::now();
        session.command(guest, "hexdump /file /file /file | grep -c 77", &[])?;
        Ok::<_, String>(start.elapsed().as_secs_f64())
    };
    let alone = compute(guest)?;
    host.with(|state| state.is_flooding = true);
    let in_flood = compute(guest)?;
    let frames = host.with(|state| {
        state.is_flooding = false;
        state.flood_count
    });
    println!("{alone:.1} s alone, {in_flood:.1} s beside {frames} frames");
    if frames < LEAST_FRAMES {
        return Err(format!("the flood had only {frames} frames"));
    }
    if in_flood > alone * LARGEST_FACTOR {
        return Err(format!("{in_flood:.1} s in the flood instead of {alone:.1} s"));
    }
    host.ping(1)?;
    session.command(guest, "network", &["0 half open", "0 listening, 0 for"]).map(drop)
}
