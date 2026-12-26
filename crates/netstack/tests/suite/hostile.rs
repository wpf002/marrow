//! Broken and hostile frames against stacks with sockets in all states.

use std::time::Duration;

use abi::{DatagramKind, RawNetworkConfiguration, SYSTEM_USER, SocketAddress, limits};
use netstack::{ConnectionId, DatagramId, ListenerId, QUERIES, QueryId, Stack, Step};
use random::Random;

use crate::link::{OWN, PEER, milliseconds, static_configuration};
use crate::packets::{
    ACK, FIN, OWN_HARDWARE, PEER_HARDWARE, SYN, Segment, arp_frame, ipv4_frame, read_tcp, read_udp,
    repair, tcp_frame, udp_frame,
};

const PORT: u16 = 80;
const UDP_PORT: u16 = 7;
const FRAMES_FOR_EACH: usize = 2500;

/// One end of a connection as the attacker, who sees everything, knows it.
struct Known {
    peer_port: u16,
    own_port: u16,
    next: u32,
    expected: u32,
}

struct Victim {
    stack: Stack,
    now: Duration,
    listener: ListenerId,
    connections: Vec<ConnectionId>,
    datagrams: Vec<DatagramId>,
    queries: Vec<QueryId>,
    known: Vec<Known>,
    /// Frames that are right at the moment they are made.
    good: Vec<Vec<u8>>,
}

impl Victim {
    fn new(seed: u8, uses_dhcp: bool) -> Self {
        let now = Duration::ZERO;
        let mut stack = Stack::new([seed; 32]);
        stack.attach_card(OWN_HARDWARE);
        stack.set_link(true, now);
        if !uses_dhcp {
            let configuration =
                RawNetworkConfiguration { name_servers: [PEER; 3], ..static_configuration(OWN) };
            stack.configure(&configuration, now).unwrap();
        }
        let any = |port| SocketAddress::new([0; 4], port);
        let listener = stack.listen(SYSTEM_USER, any(PORT), 16).unwrap();
        let datagrams = [(DatagramKind::Udp, UDP_PORT), (DatagramKind::Echo, 9)]
            .map(|(kind, port)| stack.open_datagram(kind, any(port)).unwrap());
        let mut victim = Self {
            stack,
            now,
            listener,
            connections: Vec::new(),
            datagrams: datagrams.to_vec(),
            queries: Vec::new(),
            known: Vec::new(),
            good: Vec::new(),
        };
        for peer_port in 1..=8 {
            victim.give(peer_port, PORT, SYN, 1000, 0, &[]);
        }
        victim.act(&mut Random::new(u64::from(seed) + 1));
        victim
    }

    fn give(
        &mut self,
        peer: u16,
        own: u16,
        flags: u8,
        sequence: u32,
        acknowledgement: u32,
        data: &[u8],
    ) {
        let options = if flags & SYN != 0 { vec![2, 4, 5, 180] } else { vec![] };
        let data = data.to_vec();
        let segment = Segment { flags, sequence, acknowledgement, window: 5000, options, data };
        let frame = tcp_frame((PEER, peer), (OWN, own), &segment);
        self.stack.receive_frame(&frame, self.now);
        self.good.push(frame);
    }

    /// Answers a frame of the stack as an honest peer would, and remembers the answer.
    fn answer(&mut self, frame: &[u8]) {
        if frame[12..14] == [8, 6] {
            if frame[28..32] == [0; 4] {
                return;
            }
            let reply = arp_frame(2, frame[38..42].try_into().unwrap(), OWN);
            self.stack.receive_frame(&reply, self.now);
            self.good.push(reply);
        } else if let Some(((own, peer), segment)) = read_tcp(frame) {
            let flags = segment.flags;
            let length = segment.data.len() as u32 + u32::from(flags & (SYN | FIN) != 0);
            let expected = segment.sequence.wrapping_add(length);
            if flags & SYN != 0 {
                let next = if flags & ACK == 0 { 500 } else { segment.acknowledgement };
                self.known.push(Known { peer_port: peer, own_port: own, next, expected });
                let answer = if flags & ACK == 0 { SYN | ACK } else { ACK };
                self.give(peer, own, answer, next, expected, &[]);
            } else if let Some(known) =
                self.known.iter_mut().find(|known| known.own_port == own && known.peer_port == peer)
            {
                known.next = segment.acknowledgement;
                known.expected = expected;
            }
        } else if let Some(datagram) = read_udp(frame) {
            if datagram.to.1 == 53 {
                let mut data = datagram.data.clone();
                data[2] = 0x81;
                data[7] = 2;
                data.extend_from_slice(&[
                    0xc0, 12, 0, 5, 0, 1, 0, 0, 0, 9, 0, 4, 1, b'x', 0xc0, 12,
                ]);
                data.extend_from_slice(&[
                    1, b'x', 0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 9, 0, 4, 7, 7, 7, 7,
                ]);
                self.good.push(udp_frame(datagram.to, datagram.from, &data));
            } else if datagram.to.1 == 67 {
                let mut data = datagram.data[..240].to_vec();
                data[0] = 2;
                data[16..20].copy_from_slice(&OWN);
                let kind = if datagram.data[242] == 1 { 2 } else { 5 };
                data.extend_from_slice(&[53, 1, kind, 54, 4, 10, 0, 0, 2, 1, 4, 255, 255, 255, 0]);
                data.extend_from_slice(&[6, 4, 10, 0, 0, 2, 51, 4, 0, 0, 4, 0, 255]);
                let offer = udp_frame((PEER, 67), ([255; 4], 68), &data);
                self.stack.receive_frame(&offer, self.now);
                self.good.push(offer);
            }
        }
        if frame[12..14] == [8, 0] {
            let mut error = [&[3, 3, 0, 0, 0, 0, 0, 0], &frame[14..42]].concat();
            let sum = crate::packets::checksum(&[&error]);
            error[2..4].copy_from_slice(&sum);
            self.good.push(ipv4_frame(PEER, OWN, 1, &error));
        }
    }

    /// Lets programs do things, and takes what the stack wants to send.
    fn act(&mut self, random: &mut Random) {
        let now = self.now;
        while let Some((id, _)) = self.stack.accept(self.listener) {
            self.connections.push(id);
        }
        if self.connections.len() < 40 {
            let target = SocketAddress::new(PEER, 100 + random.below(100) as u16);
            self.connections.extend(self.stack.connect(SYSTEM_USER, target, now).ok());
        }
        for index in (0..self.connections.len()).rev() {
            let id = self.connections[index];
            let action = random.below(40);
            let _ = match action {
                0..15 => self.stack.write(id, 1 + action as usize * 200, now, |_| Ok(())),
                15..28 => self.stack.read(id, 3000, now, |_| Ok(())),
                28 => self.stack.shut_down(id, now).map(|()| Step::Ended),
                29 => {
                    self.stack.close_connection(id, now);
                    self.connections.swap_remove(index);
                    continue;
                }
                _ => continue,
            };
        }
        for id in self.datagrams.clone() {
            let peer = SocketAddress::new(PEER, 7);
            let _ = self.stack.send_to(id, peer, 100, now, |_| Ok(()));
            let _ = self.stack.receive_from(id, 50, |_| Ok(()));
        }
        if self.queries.len() < QUERIES {
            let name = format!("n{}.org", random.below(1000));
            self.queries.extend(self.stack.start_query(&name, now).ok());
        }
        let is_done = |id: &QueryId| self.stack.query_result(*id).is_some();
        if let Some(place) = self.queries.iter().position(is_done) {
            self.stack.end_query(self.queries.swap_remove(place));
        }
        self.drain();
    }

    fn drain(&mut self) {
        let mut frame = [0; netstack::LARGEST_FRAME];
        let mut count = 0;
        loop {
            let sent = self.stack.next_frame(self.now, &mut frame);
            if let Some(length) = sent {
                self.answer(&frame[..length]);
            } else if !self.stack.deliver_loopback(self.now) {
                break;
            }
            count += 1;
            assert!(count < 20_000, "the stack never comes to rest");
        }
        let deadline = self.stack.next_deadline(self.now);
        assert!(deadline.is_none_or(|deadline| deadline > self.now), "a deadline is too early");
        let recent = self.good.len().saturating_sub(100);
        self.good.drain(..recent);
        let status = self.stack.status(self.now);
        assert!(status.connections as usize <= limits::CONNECTIONS);
        assert!(status.half_open as usize <= limits::HALF_OPEN + self.connections.len());
        assert_eq!((status.listeners, status.datagram_sockets), (1, 2));
    }

    /// A segment that is nearly right for one of the connections.
    fn segment(&self, random: &mut Random) -> Vec<u8> {
        const OFFSETS: [u32; 10] = [0, 0, 0, 1, 10, 1460, 32_767, 32_768, 1 << 31, u32::MAX];
        let mut pick =
            |start: u32| start.wrapping_add(OFFSETS[random.below(OFFSETS.len() as u64) as usize]);
        let place = pick(0) as usize % self.known.len().max(1);
        let Some(known) = self.known.get(self.known.len().saturating_sub(1 + place % 40)) else {
            return vec![0; 60];
        };
        let (sequence, acknowledgement) = (pick(known.next), pick(known.expected));
        let flags = [ACK, ACK, ACK, ACK | FIN, random.below(64) as u8][random.below(5) as usize];
        let length = [0, 0, 1, 100, 1460][random.below(5) as usize];
        let window = [0, 1, 1000, u16::MAX][random.below(4) as usize];
        let options = (0..4 * random.below(3)).map(|_| random.below(6) as u8).collect();
        let data = vec![1; length];
        let segment = Segment { flags, sequence, acknowledgement, window, options, data };
        tcp_frame((PEER, known.peer_port), (OWN, known.own_port), &segment)
    }

    fn mutated(&self, random: &mut Random) -> Vec<u8> {
        let mut frame = self.good[random.below(self.good.len() as u64) as usize].clone();
        for _ in 0..random.below(4) {
            let place = random.below(frame.len() as u64) as usize;
            frame[place] = match random.below(4) {
                0 => random.next_number() as u8,
                1 => 0,
                2 => 0xff,
                _ => frame[place] ^ 1 << random.below(8),
            };
        }
        match random.below(10) {
            0 => frame.truncate(random.below(frame.len() as u64) as usize),
            1 => frame.extend((0..random.below(50)).map(|index| index as u8)),
            _ => {}
        }
        if random.below(8) > 0 {
            repair(&mut frame);
        }
        frame
    }
}

#[test]
fn a_million_hostile_frames_do_no_harm() {
    let mut random = Random::new(77);
    for seed in 0..=u8::MAX {
        for uses_dhcp in [false, true] {
            let mut victim = Victim::new(seed, uses_dhcp);
            for count in 0..FRAMES_FOR_EACH {
                let frame = match random.below(8) {
                    0..4 => victim.segment(&mut random),
                    4..7 => victim.mutated(&mut random),
                    _ => {
                        let length = random.below(200);
                        let mut frame: Vec<u8> =
                            (0..length).map(|_| random.next_number() as u8).collect();
                        let start = [&OWN_HARDWARE[..], &PEER_HARDWARE, &[8, 0, 0x45]].concat();
                        let known = frame.len().min(start.len());
                        frame[..known].copy_from_slice(&start[..known]);
                        repair(&mut frame);
                        frame
                    }
                };
                victim.stack.receive_frame(&frame, victim.now);
                if count % 16 == 0 {
                    victim.now += milliseconds(random.below(400));
                    victim.act(&mut random);
                }
            }
            check_that_it_works(victim);
        }
    }
}

/// The stack must still do its work after all that.
fn check_that_it_works(mut victim: Victim) {
    for id in core::mem::take(&mut victim.connections) {
        victim.stack.close_connection(id, victim.now);
    }
    let now = victim.now;
    // Open connections that nobody accepts fill the backlog, as they should.
    while let Some((id, _)) = victim.stack.accept(victim.listener) {
        victim.stack.close_connection(id, now);
    }
    let configuration = static_configuration(OWN);
    victim.stack.configure(&configuration, now).unwrap();
    let target = SocketAddress::new([127, 0, 0, 1], PORT);
    let client = victim.stack.connect(SYSTEM_USER, target, now).unwrap();
    victim.drain();
    assert_eq!(victim.stack.is_open(client), Ok(true));
    let written = victim.stack.write(client, 5, now, |target| {
        target.copy_from_slice(b"alive");
        Ok(())
    });
    assert_eq!(written, Ok(Step::Moved(5)));
    victim.drain();
    let mut found = false;
    while let Some((id, peer)) = victim.stack.accept(victim.listener) {
        if peer.address == target.address {
            let step = victim.stack.read(id, 100, now, |bytes| {
                found = bytes == b"alive";
                Ok(())
            });
            assert_eq!(step, Ok(Step::Moved(5)));
        }
    }
    assert!(found);
    for id in victim.queries.drain(..) {
        victim.stack.end_query(id);
    }
}

#[test]
fn every_prefix_and_every_changed_byte_is_handled() {
    let mut random = Random::new(3);
    for uses_dhcp in [false, true] {
        let good = {
            let mut victim = Victim::new(1, uses_dhcp);
            for _ in 0..12 {
                victim.now += milliseconds(300);
                victim.act(&mut random);
            }
            victim.good
        };
        assert!(good.len() > 20);
        let mut victim = Victim::new(1, uses_dhcp);
        for frame in &good {
            for length in 0..frame.len().min(400) {
                let mut prefix = frame[..length].to_vec();
                victim.stack.receive_frame(&prefix, victim.now);
                repair(&mut prefix);
                victim.stack.receive_frame(&prefix, victim.now);
                for change in [1, 0x80, 0xff] {
                    let mut changed = frame.clone();
                    changed[length] ^= change;
                    victim.stack.receive_frame(&changed, victim.now);
                    repair(&mut changed);
                    victim.stack.receive_frame(&changed, victim.now);
                }
            }
            victim.now += milliseconds(100);
            victim.drain();
        }
        check_that_it_works(victim);
    }
}
