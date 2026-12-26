//! The DHCP client against a server written by hand.

use std::time::Duration;

use abi::{DatagramKind, Error, LeaseState, RawNetworkConfiguration, SYSTEM_USER, SocketAddress};
use netstack::Stack;

use crate::link::{milliseconds, seconds, static_configuration};
use crate::packets::{OWN_HARDWARE, arp_frame, read_udp, sent_frames, udp_frame};

const SERVER: [u8; 4] = [10, 0, 0, 2];
const LEASED: [u8; 4] = [10, 0, 0, 50];
const ALL: [u8; 4] = [255; 4];
const DISCOVER: u8 = 1;
const OFFER: u8 = 2;
const REQUEST: u8 = 3;
const DECLINE: u8 = 4;
const ACKNOWLEDGE: u8 = 5;
const REFUSE: u8 = 6;

/// A message that the client has sent.
struct Message {
    at: Duration,
    to: [u8; 4],
    data: Vec<u8>,
}

impl Message {
    fn option(&self, wanted: u8) -> Option<&[u8]> {
        let mut rest = &self.data[240..];
        while rest[0] != 255 {
            let (value, next) = rest[2..].split_at(usize::from(rest[1]));
            if rest[0] == wanted {
                return Some(value);
            }
            rest = next;
        }
        None
    }

    fn kind(&self) -> u8 {
        self.option(53).unwrap()[0]
    }
}

struct Network {
    stack: Stack,
    now: Duration,
    messages: Vec<Message>,
    /// Targets of requests with a sender of zeros.
    probes: Vec<[u8; 4]>,
}

fn standard_options(lease: u32) -> Vec<u8> {
    let start = [1, 4, 255, 255, 255, 0, 3, 4, 10, 0, 0, 2, 6, 8, 10, 0, 0, 2, 8, 8, 8, 8, 51, 4];
    [&start[..], &lease.to_be_bytes()].concat()
}

fn answer(request: &Message, kind: u8, address: [u8; 4], options: &[u8]) -> Vec<u8> {
    let mut data = vec![0; 240];
    data[..4].copy_from_slice(&[2, 1, 6, 0]);
    data[4..8].copy_from_slice(&request.data[4..8]);
    data[16..20].copy_from_slice(&address);
    data[28..34].copy_from_slice(&request.data[28..34]);
    data[236..].copy_from_slice(&[99, 130, 83, 99]);
    data.extend_from_slice(&[53, 1, kind, 54, 4]);
    data.extend_from_slice(&SERVER);
    data.extend_from_slice(options);
    data.push(255);
    data
}

impl Network {
    fn new() -> Self {
        let mut stack = Stack::new([9; 32]);
        stack.attach_card(OWN_HARDWARE);
        stack.set_link(true, Duration::ZERO);
        Self { stack, now: Duration::ZERO, messages: Vec::new(), probes: Vec::new() }
    }

    fn state(&self) -> LeaseState {
        LeaseState::from_number(self.stack.status(self.now).lease_state).unwrap()
    }

    fn address(&self) -> [u8; 4] {
        self.stack.status(self.now).configuration.address
    }

    fn collect(&mut self) {
        for frame in sent_frames(&mut self.stack, self.now) {
            if let Some(datagram) = read_udp(&frame) {
                assert_eq!((datagram.from.1, datagram.to.1), (68, 67));
                assert_eq!(datagram.data[28..34], OWN_HARDWARE);
                let has_flag = datagram.data[10] == 0x80;
                assert_eq!(has_flag, datagram.data[12..16] == [0; 4]);
                let (at, to) = (self.now, datagram.to.0);
                self.messages.push(Message { at, to, data: datagram.data });
            } else if frame[28..32] == [0; 4] {
                self.probes.push(frame[38..42].try_into().unwrap());
            } else if frame[38..42] == SERVER {
                let reply = arp_frame(2, SERVER, self.address());
                self.stack.receive_frame(&reply, self.now);
            }
        }
    }

    fn run_to(&mut self, end: Duration) {
        self.collect();
        while let Some(next) = self.stack.next_deadline(self.now).filter(|next| *next <= end) {
            self.now = next;
            self.collect();
        }
        self.now = end;
        self.collect();
    }

    fn run(&mut self, time: Duration) {
        self.run_to(self.now + time);
    }

    fn deliver(&mut self, to: [u8; 4], data: &[u8]) {
        self.stack.receive_frame(&udp_frame((SERVER, 67), (to, 68), data), self.now);
        self.collect();
    }

    /// Answers the last message.
    fn reply(&mut self, kind: u8, lease: u32) {
        let data = answer(self.messages.last().unwrap(), kind, LEASED, &standard_options(lease));
        self.deliver(ALL, &data);
    }

    fn bind(&mut self, lease: u32) {
        self.collect();
        assert_eq!(self.messages.last().unwrap().kind(), DISCOVER);
        self.reply(OFFER, lease);
        self.reply(ACKNOWLEDGE, lease);
        assert_eq!((self.state(), self.address()), (LeaseState::Checking, [0; 4]));
        self.run(seconds(2));
        assert_eq!((self.state(), self.address()), (LeaseState::Bound, LEASED));
    }
}

#[test]
fn a_lease_is_asked_for_checked_renewed_and_rebound() {
    let mut network = Network::new();
    network.bind(1000);
    assert_eq!(network.probes, [LEASED; 2]);
    let status = network.stack.status(network.now);
    assert_eq!(status.configuration.gateway, SERVER);
    assert_eq!(status.configuration.name_servers, [SERVER, [8; 4], [0; 4]]);
    assert_eq!((status.configuration.prefix_length, status.lease_seconds), (24, 998));
    let request = &network.messages[1];
    assert_eq!(request.kind(), REQUEST);
    assert_eq!(request.option(50), Some(&LEASED[..]));
    assert_eq!(request.option(54), Some(&SERVER[..]));

    let count = network.messages.len();
    network.run_to(seconds(499));
    assert_eq!(network.messages.len(), count);
    network.run_to(seconds(501));
    let renewal = &network.messages[count];
    assert_eq!((renewal.kind(), renewal.to, renewal.at), (REQUEST, SERVER, seconds(500)));
    assert!(renewal.data[12..16] == LEASED && renewal.option(50).is_none());
    assert_eq!(network.state(), LeaseState::Renewing);
    let data = answer(renewal, ACKNOWLEDGE, LEASED, &standard_options(1000));
    let other = answer(renewal, ACKNOWLEDGE, [10, 0, 0, 51], &standard_options(1000));
    network.deliver(LEASED, &other);
    assert_eq!((network.state(), network.address()), (LeaseState::Renewing, LEASED));
    network.deliver(LEASED, &data);
    assert_eq!(network.state(), LeaseState::Bound);
    assert_eq!(network.stack.status(network.now).lease_seconds, 999);

    // Nobody answers until the end.
    network.run_to(seconds(500 + 874));
    assert_eq!(network.state(), LeaseState::Renewing);
    network.run_to(seconds(500 + 876));
    assert_eq!(network.state(), LeaseState::Rebinding);
    assert_eq!(network.messages.last().unwrap().to, ALL);
    assert_eq!(network.address(), LEASED);
    let sent = network.messages.iter().filter(|message| message.at >= seconds(1000)).count();
    assert!((4..12).contains(&sent), "{sent} requests");
    network.run_to(seconds(1501));
    assert_eq!((network.state(), network.address()), (LeaseState::Discovering, [0; 4]));
}

#[test]
fn a_server_cannot_make_the_client_renew_all_the_time() {
    for (renewal, expected) in [(1, 500), (29, 500), (30, 30)] {
        let mut network = Network::new();
        network.collect();
        let times = [58, 4, 0, 0, 0, renewal, 59, 4, 0, 0, 0, 200];
        let options = [&standard_options(1000)[..], &times].concat();
        for kind in [OFFER, ACKNOWLEDGE] {
            let data = answer(network.messages.last().unwrap(), kind, LEASED, &options);
            network.deliver(ALL, &data);
        }
        let count = network.messages.len();
        network.run_to(seconds(501));
        assert_eq!(network.messages[count].at, seconds(expected));
    }
}

#[test]
fn the_end_of_a_lease_cuts_off_what_uses_the_address() {
    let mut network = Network::new();
    network.bind(100);
    let socket =
        network.stack.open_datagram(DatagramKind::Udp, SocketAddress::new(LEASED, 5)).unwrap();
    let now = network.now;
    let connection =
        network.stack.connect(SYSTEM_USER, SocketAddress::new(SERVER, 5), now).unwrap();
    network.run_to(seconds(99));
    assert_eq!(network.stack.is_open(connection), Ok(false));
    network.stack.take_changes();
    network.run_to(seconds(100));
    assert_eq!(network.stack.is_open(connection), Err(Error::Unreachable));
    let received = network.stack.receive_from(socket, 1, |_| Ok(()));
    assert_eq!(received, Err(Error::Unreachable));
    let changes = network.stack.take_changes();
    assert_eq!(changes.connections().collect::<Vec<_>>(), [connection.index()]);
    assert_eq!(changes.datagrams().collect::<Vec<_>>(), [socket.index()]);
}

#[test]
fn lost_messages_are_sent_again_with_growing_waits() {
    let mut network = Network::new();
    network.run(seconds(300));
    let times: Vec<_> = network.messages.iter().map(|message| message.at.as_secs_f64()).collect();
    assert!(network.messages.iter().all(|message| message.kind() == DISCOVER));
    for (pair, wait) in times.windows(2).zip([4.0, 8.0, 16.0, 32.0, 64.0, 64.0]) {
        assert!((pair[1] - pair[0] - wait).abs() <= 1.0, "{times:?}");
    }
    assert!(times.len() >= 7);
    network.reply(OFFER, 1000);
    network.run(seconds(70));
    let requests = network.messages.iter().filter(|message| message.kind() == REQUEST).count();
    assert_eq!((requests, network.state()), (4, LeaseState::Discovering));
    network.bind(u32::MAX);
    assert_eq!(network.stack.status(network.now).lease_seconds, u64::MAX);
    assert_eq!(network.stack.next_deadline(network.now), None);
}

#[test]
fn refusals_and_users_of_the_address_start_the_search_again() {
    let mut network = Network::new();
    network.collect();
    network.reply(OFFER, 1000);
    network.reply(REFUSE, 1000);
    assert_eq!(network.state(), LeaseState::Discovering);
    network.run(seconds(6));
    for operation in [1, 2] {
        network.reply(OFFER, 1000);
        network.reply(ACKNOWLEDGE, 1000);
        network.run(milliseconds(500));
        // Another machine that asks for the address, and one that answers.
        let (sender, target) = if operation == 1 { ([0; 4], LEASED) } else { (LEASED, [0; 4]) };
        network.stack.receive_frame(&arp_frame(operation, sender, target), network.now);
        network.collect();
        let decline = network.messages.last().unwrap();
        assert_eq!((decline.kind(), decline.to), (DECLINE, ALL));
        assert_eq!(decline.option(50), Some(&LEASED[..]));
        assert_eq!(network.address(), [0; 4]);
        let count = network.messages.len();
        network.run(milliseconds(9900));
        assert_eq!(network.messages.len(), count);
        network.run(milliseconds(200));
        assert_eq!(network.messages.len(), count + 1);
    }
    network.bind(1000);
    network.run(seconds(500));
    network.reply(REFUSE, 1000);
    assert_eq!((network.state(), network.address()), (LeaseState::Discovering, [0; 4]));
}

#[test]
fn the_address_is_confirmed_when_the_link_comes_back() {
    let mut network = Network::new();
    network.bind(1000);
    for is_answered in [true, false] {
        network.stack.set_link(false, network.now);
        assert_eq!((network.state(), network.address()), (LeaseState::Idle, LEASED));
        network.run(seconds(5));
        network.stack.set_link(true, network.now);
        network.collect();
        assert_eq!(network.state(), LeaseState::Confirming);
        let request = network.messages.last().unwrap();
        assert!(request.option(54).is_none() && request.option(50) == Some(&LEASED[..]));
        if is_answered {
            network.reply(ACKNOWLEDGE, 1000);
        }
        network.run(seconds(10));
        assert_eq!((network.state(), network.address()), (LeaseState::Bound, LEASED));
    }
    // While the link is gone, both the renewal and the end of the lease pass.
    network.stack.set_link(false, network.now);
    network.run(seconds(600));
    network.stack.set_link(true, network.now);
    network.run(seconds(11));
    assert_eq!(network.state(), LeaseState::Renewing);
    network.stack.set_link(false, network.now);
    network.run(seconds(600));
    assert_eq!(network.address(), [0; 4]);
    network.stack.set_link(true, network.now);
    network.bind(1000);
}

#[test]
fn only_right_and_usable_answers_count() {
    let mut network = Network::new();
    network.collect();
    let request = network.messages.pop().unwrap();
    let good = answer(&request, OFFER, LEASED, &standard_options(1000));
    let with = |place: usize, value: u8| {
        let mut data = good.clone();
        data[place] = value;
        data
    };
    let bad = [
        with(4, good[4] ^ 1),
        with(28, good[28] ^ 4),
        with(0, 1),
        with(236, 0),
        with(242, REFUSE),
        // An address outside of all networks, and masks with a hole and of 31 bits.
        with(16, 127),
        with(19, 255),
        with(252, 254),
        with(254, 254),
        // The server is a group.
        with(245, 224),
        answer(&request, OFFER, LEASED, &standard_options(59)),
        answer(&request, OFFER, LEASED, &standard_options(1000)[6..]),
        answer(&request, OFFER, LEASED, &standard_options(1000)[..18]),
    ];
    for (index, data) in bad.iter().enumerate() {
        network.deliver(ALL, data);
        assert_eq!(network.state(), LeaseState::Discovering, "answer {index}");
    }
    network.deliver([10, 0, 0, 77], &good);
    network.stack.receive_frame(&udp_frame((SERVER, 66), (ALL, 68), &good), network.now);
    assert_eq!(network.state(), LeaseState::Discovering);
    for length in 0..good.len() - 1 {
        // The lease time comes last, so without it there is no offer.
        network.deliver(ALL, &good[..length]);
        assert_eq!(network.state(), LeaseState::Discovering, "length {length}");
    }
    network.deliver(ALL, &good);
    assert_eq!(network.state(), LeaseState::Requesting);
    // An acknowledgement of another server, and one for another address.
    let request = network.messages.pop().unwrap();
    let mut other = answer(&request, ACKNOWLEDGE, LEASED, &standard_options(1000));
    other[248] = 9;
    network.deliver(LEASED, &other);
    let other = answer(&request, ACKNOWLEDGE, [10, 0, 0, 51], &standard_options(1000));
    network.deliver(LEASED, &other);
    assert_eq!(network.state(), LeaseState::Requesting);
}

#[test]
fn options_may_be_spread_repeated_and_unfinished() {
    let mut network = Network::new();
    network.collect();
    let request = network.messages.pop().unwrap();
    // The mask and the lease lie in the fields for the file and the server's name. The gateway is
    // outside of the network, and the second mask doesn't count.
    let options = [0, 0, 52, 1, 3, 3, 4, 192, 168, 0, 1, 77, 0, 1, 4, 255, 0, 0, 0];
    let mut data = answer(&request, OFFER, LEASED, &options);
    data[108..115].copy_from_slice(&[1, 4, 255, 255, 0, 0, 255]);
    data[44..50].copy_from_slice(&[51, 4, 0, 0, 4, 0]);
    data[50..53].copy_from_slice(&[99, 200, 1]);
    let main_mask = data.len() - 7;
    data[main_mask] = 78;
    data.pop();
    network.deliver(ALL, &data);
    assert_eq!(network.state(), LeaseState::Requesting);
    data[242] = ACKNOWLEDGE;
    network.deliver(LEASED, &data);
    network.run(seconds(2));
    let configuration = network.stack.status(network.now).configuration;
    assert_eq!((configuration.prefix_length, configuration.gateway), (16, [0; 4]));
}

#[test]
fn modes_can_change_at_any_moment() {
    let dhcp = RawNetworkConfiguration { mode: 1, ..Default::default() };
    for step in 0..6 {
        let mut network = Network::new();
        network.collect();
        if step > 0 {
            network.reply(OFFER, 1000);
        }
        if step > 1 {
            network.reply(ACKNOWLEDGE, 1000);
        }
        network.run(seconds([0, 0, 0, 3, 600, 900][step]));
        let now = network.now;
        network.stack.configure(&static_configuration([10, 0, 0, 7]), now).unwrap();
        let count = network.messages.len();
        network.run(seconds(2000));
        assert_eq!((network.messages.len(), network.address()), (count, [10, 0, 0, 7]));
        assert_eq!(network.state(), LeaseState::Idle);
        network.stack.configure(&dhcp, network.now).unwrap();
        assert_eq!(network.address(), [0; 4]);
        network.bind(1000);
        network.stack.configure(&RawNetworkConfiguration::default(), network.now).unwrap();
        assert_eq!(network.address(), [0; 4]);
        assert_eq!(network.stack.next_deadline(network.now), None);
    }
}
