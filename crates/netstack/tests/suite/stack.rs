//! Sockets, ARP and ICMP over a link between two stacks.

use crate::link::{Link, OWN, PEER, milliseconds, seconds, static_configuration};
use std::time::Duration;

use crate::packets::{
    SYN, Segment, arp_frame, checksum, ipv4_frame, repair, sent_frames, tcp_frame, udp_frame,
};
use abi::{DatagramKind, Error, RawNetworkConfiguration, SocketAddress};
use netstack::{DatagramId, Stack};

const NOBODY: [u8; 4] = [10, 0, 0, 99];

fn send(
    stack: &mut Stack,
    id: DatagramId,
    peer: SocketAddress,
    data: &[u8],
) -> Result<bool, Error> {
    let now = milliseconds(0);
    stack.send_to(id, peer, data.len(), now, |target| {
        target.copy_from_slice(data);
        Ok(())
    })
}

fn receive(stack: &mut Stack, id: DatagramId) -> Result<Option<(Vec<u8>, SocketAddress)>, Error> {
    let mut data = Vec::new();
    let received = stack.receive_from(id, 2000, |bytes| {
        data.extend_from_slice(bytes);
        Ok(())
    })?;
    Ok(received.map(|(length, sender)| {
        assert_eq!(length, data.len());
        (data, sender)
    }))
}

fn open(stack: &mut Stack, address: [u8; 4], port: u16) -> DatagramId {
    stack.open_datagram(DatagramKind::Udp, SocketAddress::new(address, port)).unwrap()
}

#[test]
fn datagrams_cross_the_link_and_the_loopback() {
    let mut link = Link::new(1);
    let server = open(&mut link.stacks[1], [0; 4], 7);
    let client = open(&mut link.stacks[0], [0; 4], 0);
    for length in [0, 1, 1471, 1472] {
        let data: Vec<u8> = (0..length).map(|index| index as u8).collect();
        assert_eq!(send(&mut link.stacks[0], client, SocketAddress::new(PEER, 7), &data), Ok(true));
        link.run(milliseconds(10));
        let (received, sender) = receive(&mut link.stacks[1], server).unwrap().unwrap();
        assert!(received == data && sender.address == OWN && sender.port >= 49152);
        assert_eq!(receive(&mut link.stacks[1], server), Ok(None));
    }
    let long = [0; 1473];
    let peer = SocketAddress::new(PEER, 7);
    assert_eq!(send(&mut link.stacks[0], client, peer, &long), Err(Error::TooLong));

    let local = open(&mut link.stacks[0], [127, 0, 0, 1], 9);
    for address in [[127, 0, 0, 1], OWN] {
        let id = open(&mut link.stacks[0], address, 10);
        assert_eq!(
            send(&mut link.stacks[0], local, SocketAddress::new(address, 10), b"x"),
            Ok(true)
        );
        link.run(milliseconds(1));
        let sender = SocketAddress::new([127, 0, 0, 1], 9);
        assert_eq!(receive(&mut link.stacks[0], id), Ok(Some((b"x".to_vec(), sender))));
        link.stacks[0].close_datagram(id);
    }
    assert_eq!(send(&mut link.stacks[0], local, peer, b"x"), Err(Error::Unreachable));
}

#[test]
fn ports_belong_to_one_socket() {
    let mut link = Link::new(2);
    let stack = &mut link.stacks[0];
    let mut try_open =
        |address, port| stack.open_datagram(DatagramKind::Udp, SocketAddress::new(address, port));
    assert!(try_open(OWN, 5).is_ok());
    assert!(try_open([127, 0, 0, 1], 5).is_ok());
    assert_eq!(try_open([0; 4], 5), Err(Error::AddressInUse));
    assert_eq!(try_open(OWN, 5), Err(Error::AddressInUse));
    assert_eq!(try_open(PEER, 6), Err(Error::AddressInUse));
    assert_eq!(try_open([0; 4], 68), Err(Error::AddressInUse));
    for _ in 2..abi::limits::DATAGRAM_SOCKETS {
        assert!(try_open([0; 4], 0).is_ok());
    }
    assert_eq!(try_open([0; 4], 0), Err(Error::LimitReached));
}

#[test]
fn echo_requests_are_answered_and_errors_reported_once() {
    let mut link = Link::new(3);
    let echo =
        link.stacks[0].open_datagram(DatagramKind::Echo, SocketAddress::new([0; 4], 0)).unwrap();
    for (sequence, address) in [(0, PEER), (1, OWN), (65535, [127, 0, 0, 1])] {
        let peer = SocketAddress::new(address, sequence);
        assert_eq!(send(&mut link.stacks[0], echo, peer, b"data"), Ok(true));
        link.run(milliseconds(10));
        assert_eq!(receive(&mut link.stacks[0], echo), Ok(Some((b"data".to_vec(), peer))));
        assert_eq!(receive(&mut link.stacks[0], echo), Ok(None));
    }
    let socket = open(&mut link.stacks[0], [0; 4], 0);
    assert_eq!(send(&mut link.stacks[0], socket, SocketAddress::new(PEER, 7), b"x"), Ok(true));
    link.run(milliseconds(10));
    assert!(link.stacks[0].can_receive(socket));
    assert_eq!(receive(&mut link.stacks[0], socket), Err(Error::ConnectionRefused));
    assert_eq!(receive(&mut link.stacks[0], socket), Ok(None));
}

#[test]
fn machines_that_do_not_answer_are_unreachable_and_do_not_stop_others() {
    let mut link = Link::new(4);
    let socket = open(&mut link.stacks[0], [0; 4], 0);
    let server = open(&mut link.stacks[1], [0; 4], 7);
    for _ in 0..5 {
        assert_eq!(
            send(&mut link.stacks[0], socket, SocketAddress::new(NOBODY, 7), b"x"),
            Ok(true)
        );
    }
    assert_eq!(send(&mut link.stacks[0], socket, SocketAddress::new(PEER, 7), b"y"), Ok(true));
    link.run(milliseconds(100));
    assert!(receive(&mut link.stacks[1], server).unwrap().is_some());
    link.run(milliseconds(2800));
    assert_eq!(receive(&mut link.stacks[0], socket), Ok(None));
    link.run(milliseconds(200));
    let requests = link.frames(0).filter(|frame| frame[12..14] == [8, 6] && frame[41] == 99);
    assert_eq!(requests.count(), 3);
    assert_eq!(receive(&mut link.stacks[0], socket), Err(Error::Unreachable));
    // Within five seconds nobody is asked again.
    let before = link.frames(0).count();
    let now = link.now();
    let sent = link.stacks[0].send_to(socket, SocketAddress::new(NOBODY, 7), 0, now, |_| Ok(()));
    assert_eq!(sent, Ok(true));
    link.run(milliseconds(100));
    assert_eq!(receive(&mut link.stacks[0], socket), Err(Error::Unreachable));
    assert_eq!(link.frames(0).count(), before);
}

#[test]
fn a_flood_of_requests_does_not_stop_a_socket() {
    let mut link = Link::new(5);
    let socket = open(&mut link.stacks[0], [0; 4], 0);
    let server = open(&mut link.stacks[1], [0; 4], 7);
    assert_eq!(send(&mut link.stacks[0], socket, SocketAddress::new(PEER, 7), b"1"), Ok(true));
    link.run(milliseconds(10));
    let now = link.now();
    for sender in 0..100 {
        let mut request = [0; 42];
        request[..6].fill(0xff);
        request[6..12].copy_from_slice(&[2, 0, 0, 0, 9, sender]);
        request[12..22].copy_from_slice(&[8, 6, 0, 1, 8, 0, 6, 4, 0, 1]);
        request[22..28].copy_from_slice(&[2, 0, 0, 0, 9, sender]);
        request[28..32].copy_from_slice(&[10, 0, 0, 100 + sender % 50]);
        request[38..].copy_from_slice(&OWN);
        link.stacks[0].receive_frame(&request, now);
    }
    assert_eq!(link.stacks[0].status(now).dropped, 92);
    assert_eq!(send(&mut link.stacks[0], socket, SocketAddress::new(PEER, 7), b"2"), Ok(true));
    let mut frame = [0; netstack::LARGEST_FRAME];
    let sent = (0..2)
        .any(|_| link.stacks[0].next_frame(now, &mut frame).is_some() && frame[12..14] == [8, 0]);
    assert!(sent, "the datagram waits for too long");
    assert!(receive(&mut link.stacks[1], server).unwrap().is_some());
}

#[test]
fn learned_addresses_expire_and_are_refreshed_while_in_use() {
    let mut link = Link::new(6);
    let socket = open(&mut link.stacks[0], [0; 4], 0);
    let _server = open(&mut link.stacks[1], [0; 4], 7);
    let requests = |link: &Link| {
        let requests = link.frames(0).filter(|frame| frame[12..14] == [8, 6]);
        requests.map(|frame| frame[0] == 0xff).collect::<Vec<_>>()
    };
    for wait in [0, 239, 2] {
        link.run(seconds(wait));
        assert_eq!(send(&mut link.stacks[0], socket, SocketAddress::new(PEER, 7), b""), Ok(true));
        link.run(milliseconds(10));
    }
    assert_eq!(requests(&link), [true, false]);
    link.run(seconds(301));
    let now = link.now();
    let peer = SocketAddress::new(PEER, 7);
    assert_eq!(link.stacks[0].send_to(socket, peer, 0, now, |_| Ok(())), Ok(true));
    link.run(milliseconds(10));
    assert_eq!(requests(&link), [true, false, true]);
}

#[test]
fn configurations_are_checked_and_applied() {
    let mut link = Link::new(7);
    let now = link.now();
    let good = static_configuration(OWN);
    let bad = [
        RawNetworkConfiguration { mode: 3, ..good },
        RawNetworkConfiguration { mode: 0, ..good },
        RawNetworkConfiguration { mode: 1, prefix_length: 1, ..Default::default() },
        RawNetworkConfiguration { prefix_length: 0, ..good },
        RawNetworkConfiguration { prefix_length: 31, ..good },
        RawNetworkConfiguration { prefix_length: u32::MAX, ..good },
        RawNetworkConfiguration { prefix_length: 33, gateway: PEER, ..good },
        RawNetworkConfiguration { address: [10, 0, 0, 0], ..good },
        RawNetworkConfiguration { address: [10, 0, 0, 255], ..good },
        RawNetworkConfiguration { address: [127, 0, 0, 1], ..good },
        RawNetworkConfiguration { address: [224, 0, 0, 1], ..good },
        RawNetworkConfiguration { gateway: [10, 0, 1, 1], ..good },
        RawNetworkConfiguration { gateway: OWN, ..good },
        RawNetworkConfiguration { name_servers: [[0; 4], [255; 4], [0; 4]], ..good },
    ];
    let stack = &mut link.stacks[0];
    for configuration in bad {
        assert_eq!(stack.configure(&configuration, now), Err(Error::InvalidArgument));
    }
    assert_eq!(stack.status(now).configuration, good);
    let bound = open(stack, OWN, 5);
    let free = open(stack, [0; 4], 6);
    let new = static_configuration([10, 0, 0, 9]);
    assert_eq!(stack.configure(&new, now), Ok(()));
    let peer = SocketAddress::new(PEER, 7);
    assert_eq!(send(stack, bound, peer, b""), Err(Error::Unreachable));
    assert_eq!(receive(stack, bound), Err(Error::Unreachable));
    assert_eq!(send(stack, free, peer, b""), Ok(true));
    let elsewhere = SocketAddress::new([192, 168, 0, 1], 7);
    assert_eq!(send(stack, free, elsewhere, b""), Err(Error::Unreachable));
    let off = RawNetworkConfiguration::default();
    assert_eq!(stack.configure(&off, now), Ok(()));
    assert_eq!(send(stack, free, peer, b""), Err(Error::NoNetwork));
    assert_eq!(stack.next_deadline(now), None);
}

#[test]
fn nothing_is_believed_that_nobody_asked_for() {
    let mut link = Link::new(8);
    let now = link.now();
    let stack = &mut link.stacks[0];
    let socket = open(stack, [0; 4], 7);
    let peer = SocketAddress::new(PEER, 7);
    // A reply without a request, an announcement, and requests teach the stack nothing. A machine
    // that asks twice at once gets one answer.
    stack.receive_frame(&arp_frame(1, PEER, OWN), now);
    stack.receive_frame(&arp_frame(2, PEER, OWN), now);
    stack.receive_frame(&arp_frame(1, PEER, PEER), now);
    stack.receive_frame(&arp_frame(1, PEER, OWN), now);
    let mut frame = [0; netstack::LARGEST_FRAME];
    assert_eq!(stack.next_frame(now, &mut frame), Some(42));
    assert_eq!((frame[21], &frame[22..32]), (2, &[2, 0, 0, 0, 0, 1, 10, 0, 0, 1][..]));
    assert_eq!(send(stack, socket, peer, b"x"), Ok(true));
    assert_eq!(stack.next_frame(now, &mut frame), Some(42));
    assert_eq!((frame[21], &frame[..6]), (1, &[0xff; 6][..]));
    stack.receive_frame(&arp_frame(2, NOBODY, OWN), now);
    assert_eq!(stack.next_frame(now, &mut frame), None);
    // A reply that comes too late counts for as little, and the stack asks again.
    let now = now + milliseconds(2000);
    stack.receive_frame(&arp_frame(2, PEER, OWN), now);
    assert_eq!(stack.next_frame(now, &mut frame), Some(42));
    stack.receive_frame(&arp_frame(2, PEER, OWN), now);
    assert_eq!(stack.next_frame(now, &mut frame), Some(43));

    // Errors about a datagram that was sent, about one to another port, and from another socket.
    let sent = frame[14..42].to_vec();
    for (place, is_real) in [(23, false), (21, false), (19, false), (0, true)] {
        let mut quoted = sent.clone();
        quoted[place] ^= u8::from(!is_real);
        let mut error = [&[3, 3, 0, 0, 0, 0, 0, 0], &quoted[..]].concat();
        let sum = checksum(&[&error]);
        error[2..4].copy_from_slice(&sum);
        stack.receive_frame(&ipv4_frame(PEER, OWN, 1, &error), now);
        assert_eq!(stack.can_receive(socket), is_real);
    }

    // An error about a datagram to nowhere, from a socket that has sent nothing.
    let silent = open(stack, [0; 4], 8);
    let mut quoted = sent;
    quoted[16..20].fill(0);
    quoted[20..24].copy_from_slice(&[0, 8, 0, 0]);
    let mut error = [&[3, 3, 0, 0, 0, 0, 0, 0], &quoted[..]].concat();
    let sum = checksum(&[&error]);
    error[2..4].copy_from_slice(&sum);
    stack.receive_frame(&ipv4_frame(PEER, OWN, 1, &error), now);
    assert!(!stack.can_receive(silent));
}

/// Frames that the stack sends at this moment, but not more than any test expects.
fn count_frames(stack: &mut Stack, now: Duration) -> usize {
    const LIMIT: usize = 100;
    let mut frame = [0; netstack::LARGEST_FRAME];
    let count = (0..LIMIT).take_while(|_| stack.next_frame(now, &mut frame).is_some()).count();
    assert!(count < LIMIT, "the stack doesn't come to rest");
    assert!(stack.next_deadline(now).is_none_or(|deadline| deadline > now), "too early");
    count
}

#[test]
fn many_machines_that_do_not_answer_are_asked_for_in_turn() {
    const ENTRIES: usize = 32;
    let mut link = Link::new(12);
    let stack = &mut link.stacks[0];
    let mut now = milliseconds(0);
    for port in [80, 81] {
        stack.listen(SocketAddress::new([0; 4], port), 16).unwrap();
    }
    let sockets: Vec<_> = (0..15).map(|_| open(stack, [0; 4], 0)).collect();
    let syn = Segment {
        flags: SYN,
        sequence: 1,
        acknowledgement: 0,
        window: 1000,
        options: vec![],
        data: vec![],
    };
    for host in 0..60 {
        let from = ([10, 0, 0, 10 + host], 1000);
        stack.receive_frame(&tcp_frame(from, (OWN, 80 + u16::from(host % 2)), &syn), now);
        let peer = SocketAddress::new([10, 0, 0, 100 + host], 7);
        let sent = stack.send_to(sockets[usize::from(host / 4)], peer, 0, now, |_| Ok(()));
        assert_eq!(sent, Ok(true));
    }
    assert_eq!(count_frames(stack, now), ENTRIES);
    // 120 addresses in groups of 32 take 4 s each. Later the connections ask again.
    let mut frames = 0;
    while let Some(next) = stack.next_deadline(now).filter(|next| *next < seconds(20)) {
        now = next;
        frames += count_frames(stack, now);
    }
    assert!(frames <= 5 * 3 * ENTRIES, "{frames} requests");
    for socket in sockets {
        assert_eq!(receive(stack, socket), Err(Error::Unreachable));
    }
}

#[test]
fn an_address_in_use_stays_known_while_others_are_looked_for() {
    let mut link = Link::new(13);
    let _server = open(&mut link.stacks[1], [0; 4], 7);
    let user = open(&mut link.stacks[0], [0; 4], 0);
    let peer = SocketAddress::new(PEER, 7);
    let sockets: Vec<_> = (0..10).map(|_| open(&mut link.stacks[0], [0; 4], 0)).collect();
    let send_now = |link: &mut Link, socket, peer| {
        let now = link.now();
        assert_eq!(link.stacks[0].send_to(socket, peer, 0, now, |_| Ok(())), Ok(true));
        link.run(milliseconds(10));
    };
    send_now(&mut link, user, peer);
    for host in 0..40 {
        let nobody = SocketAddress::new([10, 0, 0, 100 + host], 7);
        send_now(&mut link, sockets[usize::from(host / 4)], nobody);
        if host % 10 == 0 {
            send_now(&mut link, user, peer);
        }
    }
    send_now(&mut link, user, peer);
    link.run(seconds(10));
    let is_request = |frame: &&[u8]| frame[12..14] == [8, 6] && frame[38..42] == PEER;
    assert_eq!(link.frames(0).filter(is_request).count(), 1);
}

#[test]
fn a_new_socket_has_nothing_to_do_with_a_closed_one() {
    let mut link = Link::new(14);
    let _server = open(&mut link.stacks[1], [0; 4], 7);
    // Packets to four machines, since only three may wait for the same one.
    let old = open(&mut link.stacks[0], [0; 4], 0);
    for host in 0..4 {
        let peer = SocketAddress::new([10, 0, 0, 90 + host], 7);
        assert_eq!(send(&mut link.stacks[0], old, peer, b"x"), Ok(true));
    }
    link.run(seconds(1));
    link.stacks[0].close_datagram(old);
    let new = open(&mut link.stacks[0], [0; 4], 0);
    assert_eq!(new, old);
    for _ in 0..3 {
        assert_eq!(send(&mut link.stacks[0], new, SocketAddress::new(PEER, 7), b"y"), Ok(true));
    }
    assert!(link.stacks[0].can_send(new));
    link.run(seconds(5));
    assert_eq!(receive(&mut link.stacks[0], new), Ok(None));

    // What a closed socket has sent still goes out, but many of them can't fill the memory.
    link.stacks[0].close_datagram(new);
    let dropped = |link: &Link| link.stacks[0].status(link.now()).dropped;
    let (sent_before, dropped_before) = (link.frames(0).count(), dropped(&link));
    for _ in 0..12 {
        let socket = open(&mut link.stacks[0], [0; 4], 0);
        assert_eq!(send(&mut link.stacks[0], socket, SocketAddress::new(PEER, 7), b"z"), Ok(true));
        link.stacks[0].close_datagram(socket);
    }
    link.run(milliseconds(10));
    assert_eq!(link.frames(0).count(), sent_before + 8);
    assert_eq!(dropped(&link), dropped_before + 4);
}

#[test]
fn a_connection_never_opens_to_itself() {
    let mut link = Link::new(15);
    let connect = |stack: &mut Stack, port| {
        let peer = SocketAddress::new([127, 0, 0, 1], port);
        let id = stack.connect(peer, Duration::ZERO).unwrap();
        SocketAddress::from_bits(stack.addresses(id).local).unwrap().port
    };
    // Stacks with the same seed choose the same port.
    let port = connect(&mut link.stacks[0], 9);
    assert_ne!(connect(&mut Link::new(15).stacks[0], port), port);
}

#[test]
fn packets_that_must_not_be_answered_are_not() {
    let mut link = Link::new(9);
    let now = link.now();
    let stack = &mut link.stacks[0];
    let mut echo = [8, 0, 0, 0, 0, 1, 0, 1];
    let sum = checksum(&[&echo]);
    echo[2..4].copy_from_slice(&sum);
    let mut answers = |frame: &[u8]| {
        stack.receive_frame(frame, now);
        // An answer first asks for the address of the peer.
        let is_answered = stack.next_deadline(now) == Some(now);
        assert!(!is_answered || sent_frames(stack, now).len() == 1);
        stack.set_link(false, now);
        stack.set_link(true, now);
        is_answered
    };
    assert!(answers(&ipv4_frame(PEER, OWN, 1, &echo)));
    let mut fragment = ipv4_frame(PEER, OWN, 1, &echo);
    fragment[20] = 0x20;
    repair(&mut fragment);
    let from_group = ipv4_frame([224, 0, 0, 1], OWN, 1, &echo);
    let quiet = [
        fragment,
        from_group,
        ipv4_frame(OWN, OWN, 1, &echo),
        ipv4_frame([127, 0, 0, 1], OWN, 1, &echo),
        ipv4_frame(PEER, [127, 0, 0, 1], 1, &echo),
        ipv4_frame([10, 0, 0, 255], OWN, 1, &echo),
        ipv4_frame(PEER, [10, 0, 0, 255], 1, &echo),
        ipv4_frame(PEER, [255; 4], 1, &echo),
        ipv4_frame(PEER, NOBODY, 1, &echo),
        udp_frame((PEER, 5), ([255; 4], 5), b"x"),
    ];
    for (index, frame) in quiet.iter().enumerate() {
        assert!(!answers(frame), "frame {index}");
    }
    let count = (0..60).filter(|_| answers(&udp_frame((PEER, 5), (OWN, 5), b"x"))).count();
    assert_eq!(count, 50);
    assert_eq!(link.stacks[0].status(now).dropped, 5);
}

#[test]
fn listeners_share_a_port_only_with_different_addresses() {
    let mut link = Link::new(10);
    let now = link.now();
    let stack = &mut link.stacks[0];
    let listen =
        |stack: &mut Stack, address, port| stack.listen(SocketAddress::new(address, port), 1);
    let own = listen(stack, OWN, 80).unwrap();
    let local = listen(stack, [127, 0, 0, 1], 80).unwrap();
    assert_eq!(listen(stack, [0; 4], 80), Err(Error::AddressInUse));
    assert_eq!(listen(stack, PEER, 81), Err(Error::AddressInUse));
    stack.connect(SocketAddress::new(OWN, 80), now).unwrap();
    link.run(milliseconds(1));
    let stack = &mut link.stacks[0];
    assert!(!stack.can_accept(local) && stack.can_accept(own));
    assert_eq!(stack.take_changes().listeners().collect::<Vec<_>>(), [own.index()]);
    for port in 2..abi::limits::LISTENERS {
        assert!(listen(stack, [0; 4], 100 + port as u16).is_ok());
    }
    assert_eq!(listen(stack, [0; 4], 99), Err(Error::LimitReached));
    for (peer, error) in [
        (SocketAddress::new([0; 4], 1), Error::InvalidArgument),
        (SocketAddress::new(PEER, 0), Error::InvalidArgument),
        (SocketAddress::new([10, 0, 0, 255], 1), Error::Unreachable),
        (SocketAddress::new([8; 4], 1), Error::Unreachable),
    ] {
        assert_eq!(stack.connect(peer, now), Err(error));
    }
    stack.set_link(false, now);
    assert_eq!(stack.connect(SocketAddress::new(PEER, 1), now), Err(Error::NoNetwork));
}
