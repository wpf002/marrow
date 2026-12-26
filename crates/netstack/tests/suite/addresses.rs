//! Many machines at once, most of which don't answer, against the table of hardware addresses.

use std::time::Duration;

use abi::{Error, SYSTEM_USER, SocketAddress};
use netstack::Stack;

use crate::link::{Link, OWN, PEER, milliseconds, seconds};
use crate::packets::{ACK, SYN, Segment, arp_frame, read_tcp, tcp_frame};
use crate::stack::{open, receive};

/// The only machine that answers in some tests.
const LIVE: [u8; 4] = [10, 0, 0, 200];
const ENTRIES: usize = 32;

fn syn(from: ([u8; 4], u16), port: u16) -> Vec<u8> {
    let segment = Segment {
        flags: SYN,
        sequence: 1,
        acknowledgement: 0,
        window: 1000,
        options: vec![],
        data: vec![],
    };
    tcp_frame(from, (OWN, port), &segment)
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
    let mut link = Link::new(12);
    let stack = &mut link.stacks[0];
    let mut now = milliseconds(0);
    for port in [80, 81] {
        stack.listen(SYSTEM_USER, SocketAddress::new([0; 4], port), 16).unwrap();
    }
    let sockets: Vec<_> = (0..15).map(|_| open(stack, [0; 4], 0)).collect();
    for host in 0..60 {
        let from = ([10, 0, 0, 10 + host], 1000);
        stack.receive_frame(&syn(from, 80 + u16::from(host % 2)), now);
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

/// Runs the stack until `end`. True as soon as it sends a packet to [`LIVE`].
fn reaches_live(stack: &mut Stack, now: &mut Duration, end: Duration) -> bool {
    let mut frame = [0; netstack::LARGEST_FRAME];
    loop {
        while stack.next_frame(*now, &mut frame).is_some() {
            if frame[12..14] == [8, 0] {
                return true;
            }
            if frame[38..42] == LIVE {
                stack.receive_frame(&arp_frame(2, LIVE, OWN), *now);
            }
        }
        match stack.next_deadline(*now).filter(|next| *next <= end) {
            Some(next) => *now = next,
            None => break,
        }
    }
    *now = end;
    false
}

/// How long a new connection waits for its first segment while `crowd` acts every 100 ms.
fn wait_among(stack: &mut Stack, mut crowd: impl FnMut(&mut Stack, u8, Duration)) -> Duration {
    let mut now = Duration::ZERO;
    let start = seconds(10);
    for step in 0..1000 {
        let end = milliseconds(100 * step);
        if reaches_live(stack, &mut now, end) {
            return now - start;
        }
        crowd(stack, 2 + (step % 190) as u8, now);
        if now == start {
            stack.connect(SYSTEM_USER, SocketAddress::new(LIVE, 80), now).unwrap();
        }
    }
    panic!("nothing was sent");
}

#[test]
fn a_connection_gets_its_turn_among_those_that_strangers_begin() {
    let stack = &mut Link::new(16).stacks[0];
    stack.listen(SYSTEM_USER, SocketAddress::new([0; 4], 80), 16).unwrap();
    let wait = wait_among(stack, |stack, host, now| {
        stack.receive_frame(&syn(([10, 0, 0, host], 1000), 80), now);
    });
    assert!(wait < seconds(15), "{wait:?}");
}

#[test]
fn a_connection_gets_its_turn_among_datagrams_to_nobody() {
    let stack = &mut Link::new(17).stacks[0];
    let sockets: Vec<_> = (0..12).map(|_| open(stack, [0; 4], 0)).collect();
    let mut host = 0;
    let wait = wait_among(stack, |stack, _, now| {
        for &socket in &sockets {
            while stack.can_send(socket) {
                // An error of an earlier datagram.
                if stack.can_receive(socket) {
                    assert_eq!(receive(stack, socket), Err(Error::Unreachable));
                }
                host = (host + 1) % 190;
                let peer = SocketAddress::new([10, 0, 0, 2 + host], 7);
                assert_eq!(stack.send_to(socket, peer, 0, now, |_| Ok(())), Ok(true));
            }
        }
    });
    assert!(wait < seconds(15), "{wait:?}");
}

#[test]
fn a_connection_gets_its_turn_when_places_become_free_one_by_one() {
    let stack = &mut Link::new(21).stacks[0];
    let sockets: Vec<_> = (0..12).map(|_| open(stack, [0; 4], 0)).collect();
    let mut host = 0;
    let wait = wait_among(stack, |stack, step, now| {
        // One by one until the table is full, and from then on as many as there is room for.
        let mut left = if now < seconds(4) { 1 } else { usize::MAX };
        for &socket in &sockets {
            if stack.can_receive(socket) {
                assert_eq!(receive(stack, socket), Err(Error::Unreachable), "step {step}");
            }
            while left > 0 && stack.can_send(socket) {
                left -= 1;
                host = (host + 1) % 190;
                let peer = SocketAddress::new([10, 0, 0, 2 + host], 7);
                assert_eq!(stack.send_to(socket, peer, 0, now, |_| Ok(())), Ok(true));
            }
        }
    });
    assert!(wait < seconds(15), "{wait:?}");
}

#[test]
fn a_busy_connection_does_not_decide_who_is_looked_for() {
    const BUSY: [u8; 4] = [10, 0, 0, 201];
    const STRANGERS: u8 = 4;
    let stack = &mut Link::new(22).stacks[0];
    for port in 80..84 {
        stack.listen(SYSTEM_USER, SocketAddress::new([0; 4], port), 16).unwrap();
    }
    // The new connection gets the place in the table before that of the busy one.
    let placeholder =
        stack.connect(SYSTEM_USER, SocketAddress::new([10, 0, 0, 202], 80), Duration::ZERO);
    stack.receive_frame(&syn((BUSY, 1000), 80), Duration::ZERO);
    let mut frame = [0; netstack::LARGEST_FRAME];
    let (mut now, mut host, mut received) = (Duration::ZERO, 0, 0);
    let mut own_next = None;
    for tick in 0..3000 {
        let end = milliseconds(10 * tick);
        loop {
            while let Some(length) = stack.next_frame(now, &mut frame) {
                let target: [u8; 4] = frame[38..42].try_into().unwrap();
                if frame[12..14] == [8, 6] && [LIVE, BUSY].contains(&target) {
                    stack.receive_frame(&arp_frame(2, target, OWN), now);
                } else if frame[12..14] == [8, 0] && frame[30..34] == LIVE {
                    assert!(received > 100 && now < seconds(20), "{now:?}");
                    return;
                } else if let Some((_, segment)) = read_tcp(&frame[..length]) {
                    own_next.get_or_insert(segment.sequence.wrapping_add(1));
                }
            }
            match stack.next_deadline(now).filter(|next| *next <= end) {
                Some(next) => now = next,
                None => break,
            }
        }
        now = end;
        if let Some(acknowledgement) = own_next {
            let segment = Segment {
                flags: ACK,
                sequence: 2 + received,
                acknowledgement,
                window: 1000,
                options: vec![],
                data: vec![0],
            };
            stack.receive_frame(&tcp_frame((BUSY, 1000), (OWN, 80), &segment), now);
            received += 1;
        }
        if now == seconds(5) {
            stack.close_connection(placeholder.unwrap(), now);
            stack.connect(SYSTEM_USER, SocketAddress::new(LIVE, 80), now).unwrap();
        }
        for _ in 0..STRANGERS {
            host = (host + 1) % 190;
            let port = 80 + u16::from(host % 4);
            stack.receive_frame(&syn(([10, 0, 0, 2 + host], 1000), port), now);
        }
    }
    panic!("nothing was sent");
}

#[test]
fn a_failure_is_heard_before_the_place_goes_to_another_address() {
    let stack = &mut Link::new(18).stacks[0];
    let sockets: Vec<_> = (0..8).map(|_| open(stack, [0; 4], 0)).collect();
    let mut now = Duration::ZERO;
    let connection =
        stack.connect(SYSTEM_USER, SocketAddress::new([10, 0, 0, 99], 80), now).unwrap();
    assert_eq!(count_frames(stack, now), 1);
    // The first of these fill the table, and the last one waits for a place.
    for host in 0..ENTRIES as u8 {
        let peer = SocketAddress::new([10, 0, 0, 100 + host], 7);
        let socket = sockets[usize::from(host / 4)];
        assert_eq!(stack.send_to(socket, peer, 0, now, |_| Ok(())), Ok(true));
    }
    // Nothing may look at the stack in between, since that would count as a use of the entries.
    assert!(!reaches_live(stack, &mut now, milliseconds(3001)));
    assert_eq!(stack.is_open(connection), Err(Error::Unreachable));
}
