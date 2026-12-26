//! TCP against a peer that builds each segment by hand.

use std::time::Duration;

use abi::{Error, FIRST_USER, SYSTEM_USER, SocketAddress, limits};
use netstack::{ConnectionId, ListenerId, Stack, Step};

use crate::link::{OWN, PEER, milliseconds, seconds, static_configuration};
use crate::packets::{
    ACK, FIN, OWN_HARDWARE, RST, SYN, Segment, arp_frame, ipv4_frame, read_tcp, sent_frames,
    tcp_frame,
};

const PORT: u16 = 80;
const PEER_PORT: u16 = 4000;
const PEER_START: u32 = u32::MAX - 700;
const WINDOW: u16 = 60_000;
const FULL: usize = 1460;

struct Peer {
    stack: Stack,
    now: Duration,
    own_port: u16,
    peer_port: u16,
    /// The next numbers of the peer and of the stack.
    next: u32,
    expected: u32,
    window: u16,
}

impl Peer {
    fn at(seed: u8, now: Duration) -> Self {
        let mut stack = Stack::new([seed; 32]);
        stack.attach_card(OWN_HARDWARE);
        stack.set_link(true, now);
        stack.configure(&static_configuration(OWN), now).unwrap();
        let (own_port, peer_port) = (PORT, PEER_PORT);
        Self { stack, now, own_port, peer_port, next: PEER_START, expected: 0, window: WINDOW }
    }

    fn new() -> Self {
        Self::at(1, Duration::ZERO)
    }

    fn take(&mut self) -> Vec<Segment> {
        let mut segments = Vec::new();
        loop {
            let frames = sent_frames(&mut self.stack, self.now);
            if frames.is_empty() {
                return segments;
            }
            for frame in frames {
                if let Some(((own, _), segment)) = read_tcp(&frame) {
                    self.own_port = own;
                    segments.push(segment);
                } else if frame[12..14] == [8, 6] {
                    self.stack.receive_frame(&arp_frame(2, PEER, OWN), self.now);
                }
            }
        }
    }

    fn one(&mut self) -> Segment {
        let mut segments = self.take();
        assert_eq!(segments.len(), 1, "{segments:?}");
        segments.remove(0)
    }

    /// Sends a segment and gives what comes back at once.
    fn exchange(
        &mut self,
        flags: u8,
        sequence: u32,
        acknowledgement: u32,
        data: &[u8],
    ) -> Vec<Segment> {
        let options = if flags & SYN != 0 { vec![1, 1, 2, 4, 5, 180, 0, 0] } else { Vec::new() };
        let (window, data) = (self.window, data.to_vec());
        let segment = Segment { flags, sequence, acknowledgement, window, options, data };
        let frame = tcp_frame((PEER, self.peer_port), (OWN, self.own_port), &segment);
        self.stack.receive_frame(&frame, self.now);
        self.take()
    }

    /// Sends the next data and acknowledges all.
    fn send(&mut self, flags: u8, data: &[u8]) -> Vec<Segment> {
        let sequence = self.next;
        self.next = sequence.wrapping_add(data.len() as u32 + u32::from(flags & (FIN | SYN) != 0));
        self.exchange(flags | ACK, sequence, self.expected, data)
    }

    fn listen(&mut self, backlog: usize) -> ListenerId {
        self.stack.listen(SYSTEM_USER, SocketAddress::new([0; 4], PORT), backlog).unwrap()
    }

    /// Opens a connection from the peer.
    fn open(&mut self, listener: ListenerId) -> ConnectionId {
        let sequence = self.next;
        self.next = sequence.wrapping_add(1);
        let answers = self.exchange(SYN, sequence, 0, &[]);
        assert_eq!((answers.len(), answers[0].flags), (1, SYN | ACK));
        assert_eq!(answers[0].acknowledgement, self.next);
        assert_eq!(answers[0].options, [2, 4, 5, 180]);
        self.expected = answers[0].sequence.wrapping_add(1);
        assert!(self.stack.accept(listener).is_none());
        assert_eq!(self.send(0, &[]), []);
        self.stack.accept(listener).unwrap().0
    }

    fn opened() -> (Self, ConnectionId) {
        let mut peer = Self::new();
        let listener = peer.listen(4);
        let id = peer.open(listener);
        (peer, id)
    }

    fn write(&mut self, id: ConnectionId, length: usize) -> Vec<Segment> {
        let mut written = 0;
        while written < length {
            let step = self.stack.write(id, length - written, self.now, |target| {
                target.fill(7);
                Ok(())
            });
            match step {
                Ok(Step::Moved(count)) => written += count,
                other => panic!("{other:?} after {written}"),
            }
        }
        self.take()
    }

    fn read(&mut self, id: ConnectionId) -> Result<Option<Vec<u8>>, Error> {
        let mut data = Vec::new();
        let step = self.stack.read(id, 5000, self.now, |bytes| {
            data.extend_from_slice(bytes);
            Ok(())
        })?;
        Ok((step != Step::Ended).then_some(data))
    }

    /// Lets time pass and gives what the stack sends of itself, with the times.
    fn wait(&mut self, time: Duration) -> Vec<(Duration, Segment)> {
        let end = self.now + time;
        let mut sent = Vec::new();
        while let Some(next) = self.stack.next_deadline(self.now).filter(|next| *next <= end) {
            self.now = next;
            sent.extend(self.take().into_iter().map(|segment| (next, segment)));
        }
        self.now = end;
        sent
    }

    fn connections(&self) -> u32 {
        self.stack.status(self.now).connections
    }
}

#[test]
fn sequence_numbers_wrap_on_both_sides() {
    let mut first = Peer::new();
    let listener = first.listen(1);
    first.open(listener);
    // Later by the time in which the clock brings the number to just before the end.
    let steps = (u32::MAX - 2000).wrapping_sub(first.expected);
    let mut peer = Peer::at(1, Duration::from_micros(u64::from(steps) * 4));
    let listener = peer.listen(1);
    let id = peer.open(listener);
    assert_eq!(peer.expected, u32::MAX - 2000);
    for round in 0..5 {
        let data = vec![round; 500];
        assert!(peer.send(0, &data).len() <= 1);
        assert_eq!(peer.read(id), Ok(Some(data)));
        let sent = peer.write(id, 1000);
        assert_eq!((sent[0].sequence, sent[0].data.len()), (peer.expected, 1000));
        peer.expected = peer.expected.wrapping_add(1000);
        peer.send(0, &[]);
    }
    assert!(peer.expected < 10_000 && peer.next < 10_000);
}

#[test]
fn an_attempt_is_repeated_refused_or_times_out() {
    let mut peer = Peer::new();
    let target = SocketAddress::new(PEER, PEER_PORT);
    let id = peer.stack.connect(SYSTEM_USER, target, peer.now).unwrap();
    let first = peer.one();
    assert_eq!((first.flags, first.window), (SYN, 32768));
    let sent = peer.wait(seconds(179));
    let times: Vec<_> = sent.iter().map(|(at, _)| at.as_secs()).collect();
    assert_eq!(times, [1, 3, 7, 15, 31, 63, 123]);
    assert!(sent.iter().all(|(_, segment)| *segment == first));
    assert_eq!(peer.stack.is_open(id), Ok(false));
    peer.wait(seconds(1));
    assert_eq!(peer.stack.is_open(id), Err(Error::TimedOut));

    let id = peer.stack.connect(SYSTEM_USER, target, peer.now).unwrap();
    let start = peer.one().sequence;
    // A reset without the right acknowledgement could come from anybody.
    peer.exchange(RST, 0, 0, &[]);
    peer.exchange(RST | ACK, 0, start, &[]);
    peer.exchange(RST | ACK, 0, start.wrapping_add(2), &[]);
    let answers = peer.exchange(ACK, 5, start, &[]);
    assert_eq!((answers[0].flags, answers[0].sequence), (RST, start));
    assert_eq!(peer.stack.is_open(id), Ok(false));
    peer.exchange(RST | ACK, 0, start.wrapping_add(1), &[]);
    assert_eq!(peer.stack.is_open(id), Err(Error::ConnectionRefused));
    assert_eq!(peer.read(id), Err(Error::ConnectionRefused));
    peer.stack.close_connection(id, peer.now);
    assert_eq!(peer.stack.is_open(id), Err(Error::InvalidArgument));

    // An error of ICMP counts only with the number of the segment.
    let id = peer.stack.connect(SYSTEM_USER, target, peer.now).unwrap();
    let start = peer.one().sequence;
    for (code, sequence, expected) in
        [(1, start ^ 1, Ok(false)), (4, start, Ok(false)), (1, start, Err(Error::Unreachable))]
    {
        let quoted = tcp_frame(
            (OWN, peer.own_port),
            (PEER, PEER_PORT),
            &Segment { sequence, ..closing(SYN) },
        );
        let mut message = [&[3, code, 0, 0, 0, 0, 0, 0], &quoted[14..42]].concat();
        let sum = crate::packets::checksum(&[&message]);
        message[2..4].copy_from_slice(&sum);
        peer.stack.receive_frame(&ipv4_frame([9, 9, 9, 9], OWN, 1, &message), peer.now);
        assert_eq!(peer.stack.is_open(id), expected);
    }
}

fn closing(flags: u8) -> Segment {
    Segment { flags, sequence: 0, acknowledgement: 0, window: 0, options: vec![], data: vec![] }
}

#[test]
fn both_ends_can_open_and_close_at_the_same_time() {
    let mut peer = Peer::new();
    let id =
        peer.stack.connect(SYSTEM_USER, SocketAddress::new(PEER, PEER_PORT), peer.now).unwrap();
    let start = peer.one().sequence;
    let answers = peer.exchange(SYN, 100, 0, &[]);
    assert_eq!((answers[0].flags, answers[0].sequence), (SYN | ACK, start));
    assert_eq!(answers[0].acknowledgement, 101);
    assert_eq!(peer.stack.is_open(id), Ok(false));
    (peer.next, peer.expected) = (101, start.wrapping_add(1));
    let answers = peer.exchange(SYN | ACK, 100, peer.expected, &[]);
    assert_eq!((answers[0].flags, answers[0].acknowledgement), (ACK, 101));
    assert_eq!(peer.stack.is_open(id), Ok(true));

    peer.stack.shut_down(id, peer.now).unwrap();
    assert_eq!(peer.one().flags, FIN | ACK);
    assert_eq!(peer.stack.write(id, 1, peer.now, |_| Ok(())), Err(Error::BrokenPipe));
    let answers = peer.send(FIN, &[]);
    assert_eq!(answers[0].acknowledgement, 102);
    assert_eq!(peer.read(id), Ok(None));
    peer.expected = peer.expected.wrapping_add(1);
    peer.send(0, &[]);
    peer.stack.close_connection(id, peer.now);
    assert_eq!(peer.wait(milliseconds(59_999)), []);
    assert_eq!(peer.connections(), 1);
    peer.wait(milliseconds(1));
    assert_eq!(peer.connections(), 0);
}

#[test]
fn resets_and_syns_count_only_where_they_must() {
    let (mut peer, id) = Peer::opened();
    let (next, expected) = (peer.next, peer.expected);
    for (flags, offset) in [(RST, 1), (RST, 32_767), (SYN, 0), (SYN, 9), (SYN | ACK, u32::MAX)] {
        let answers = peer.exchange(flags, next.wrapping_add(offset), expected, &[]);
        assert_eq!((answers.len(), answers[0].flags), (1, ACK), "{flags} at {offset}");
        assert_eq!((answers[0].sequence, answers[0].acknowledgement), (expected, next));
    }
    for offset in [32_769, u32::MAX, 1 << 31] {
        assert_eq!(peer.exchange(RST, next.wrapping_add(offset), 0, &[]), []);
    }
    let answers: usize = (0..50).map(|_| peer.exchange(SYN, next, 0, &[]).len()).sum();
    assert_eq!(answers, 5);
    peer.now += seconds(1);
    // Data with an acknowledgement of nothing that was sent, and data outside of the window.
    assert_eq!(peer.exchange(ACK, next, expected.wrapping_add(1), b"x")[0].flags, ACK);
    assert_eq!(peer.exchange(ACK, next, expected.wrapping_sub(70_000), b"x")[0].flags, ACK);
    assert_eq!(peer.exchange(ACK, next.wrapping_add(40_000), expected, b"x")[0].flags, ACK);
    assert_eq!(peer.exchange(0, next, 0, b"x"), []);
    assert_eq!(peer.read(id), Ok(Some(vec![])));
    peer.exchange(RST, next, 0, &[]);
    assert_eq!(peer.read(id), Err(Error::ConnectionReset));
    assert_eq!(peer.exchange(ACK, next, expected, b"x")[0].flags, RST);
}

#[test]
fn a_reset_ends_each_state_but_time_wait() {
    // The peer's FIN, our FIN, its acknowledgement.
    let cases = [
        (false, false, false, Err(Error::ConnectionReset)),
        (true, false, false, Err(Error::ConnectionReset)),
        (false, true, false, Err(Error::ConnectionReset)),
        (false, true, true, Err(Error::ConnectionReset)),
        (true, true, false, Ok(None)),
        (true, true, true, Ok(None)),
    ];
    for (peer_ends, own_ends, is_acknowledged, expected) in cases {
        for ends_first in [false, true] {
            let (mut peer, id) = Peer::opened();
            if own_ends && ends_first {
                peer.stack.shut_down(id, peer.now).unwrap();
                peer.one();
            }
            if peer_ends {
                peer.send(FIN, &[]);
            }
            if own_ends && !ends_first {
                peer.stack.shut_down(id, peer.now).unwrap();
                peer.one();
            }
            if is_acknowledged {
                peer.expected = peer.expected.wrapping_add(1);
                peer.send(0, &[]);
            }
            peer.exchange(RST, peer.next, 0, &[]);
            assert_eq!(peer.read(id), expected);
            peer.stack.close_connection(id, peer.now);
            let is_time_wait = is_acknowledged && peer_ends && ends_first;
            assert_eq!(peer.connections(), u32::from(is_time_wait));
        }
    }
    let mut peer = Peer::new();
    let listener = peer.listen(1);
    peer.exchange(SYN, 5, 0, &[]);
    assert_eq!(peer.stack.status(peer.now).half_open, 1);
    peer.exchange(RST, 6, 0, &[]);
    assert_eq!(peer.connections(), 0);
    assert!(peer.stack.accept(listener).is_none());
}

#[test]
fn lost_segments_go_again_with_growing_waits_until_patience_ends() {
    let (mut peer, id) = Peer::opened();
    assert_eq!(peer.write(id, 100).len(), 1);
    let sent = peer.wait(seconds(119));
    // The handshake took no time, so the wait begins at its lowest.
    let times: Vec<_> = sent.iter().map(|(at, _)| at.as_millis()).collect();
    assert_eq!(times, [300, 900, 2100, 4500, 9300, 18_900, 38_100, 76_500]);
    assert!(sent.iter().all(|(_, segment)| segment.data.len() == 100));
    let last = peer.wait(seconds(1));
    assert_eq!(last.last().map(|(_, segment)| segment.flags), Some(RST | ACK));
    assert_eq!(peer.read(id), Err(Error::TimedOut));
}

#[test]
fn the_window_of_congestion_grows_and_one_loss_is_repaired_at_once() {
    let (mut peer, id) = Peer::opened();
    let mut sent = peer.write(id, 16_384);
    assert_eq!(sent.len(), 3);
    let start = peer.expected;
    let acknowledge = |peer: &mut Peer, count: usize| {
        peer.expected = start.wrapping_add((count * FULL) as u32);
        peer.send(0, &[])
    };
    for count in 1..=3 {
        let more = acknowledge(&mut peer, count);
        assert_eq!(more.len(), 2, "slow start sends two for one");
        sent.extend(more);
    }
    // Six are on their way, and the first of them is lost.
    let lost = sent[3].clone();
    assert_eq!(acknowledge(&mut peer, 3).len(), 0);
    assert_eq!(acknowledge(&mut peer, 3).len(), 0);
    let again = acknowledge(&mut peer, 3);
    assert_eq!((again[0].sequence, again[0].data.len()), (lost.sequence, FULL));
    assert_eq!(again.len(), 1);
    // Its acknowledgement covers all, and half of what was on its way may follow.
    peer.write(id, 3 * FULL);
    let more = acknowledge(&mut peer, 9);
    assert!(more.len() <= 3, "{}", more.len());
}

#[test]
fn a_closed_window_is_probed_for_as_long_as_the_peer_answers() {
    let (mut peer, id) = Peer::opened();
    peer.window = 0;
    peer.send(0, &[]);
    assert_eq!(peer.write(id, 3000), []);
    let mut probes = 0;
    let end = peer.now + seconds(1000);
    while peer.now < end {
        for (_, probe) in peer.wait(milliseconds(100)) {
            assert_eq!((probe.sequence, probe.data.len()), (peer.expected, 1));
            probes += 1;
            assert_eq!(peer.send(0, &[]), []);
        }
    }
    assert!((15..30).contains(&probes), "{probes} probes");
    // The update that opens the window is lost, but a probe brings the news.
    let sent = peer.wait(seconds(60));
    peer.window = WINDOW;
    assert_eq!(sent.len(), 1);
    let sent = peer.send(0, &[]);
    let lengths = |sent: &[Segment]| sent.iter().map(|sent| sent.data.len()).collect::<Vec<_>>();
    assert_eq!(lengths(&sent), [FULL, FULL]);
    peer.expected = peer.expected.wrapping_add(2 * FULL as u32);
    assert_eq!(lengths(&peer.send(0, &[])), [80]);
    peer.window = 0;
    peer.expected = peer.expected.wrapping_add(80);
    peer.send(0, &[]);
    peer.write(id, 1);
    peer.wait(seconds(200));
    assert_eq!(peer.read(id), Err(Error::TimedOut));
}

#[test]
fn a_full_buffer_closes_the_window_and_reading_opens_it_in_steps() {
    let (mut peer, id) = Peer::opened();
    let mut window = 32768;
    let mut sent = 0;
    while window > 0 {
        let data = vec![1; FULL.min(window)];
        sent += data.len();
        for answer in peer.send(0, &data) {
            assert!(usize::from(answer.window) + sent == 32768, "the window has moved back");
        }
        window -= data.len();
    }
    peer.wait(milliseconds(40));
    // What comes to a closed window is refused, but its acknowledgement counts.
    peer.write(id, 10);
    let own = peer.expected;
    let answers = peer.exchange(ACK, peer.next, own.wrapping_add(10), b"x");
    assert_eq!((answers[0].window, answers[0].acknowledgement), (0, peer.next));
    assert_eq!(peer.wait(seconds(5)), []);
    peer.stack.read(id, 1459, peer.now, |_| Ok(())).unwrap();
    assert_eq!(peer.take(), []);
    peer.stack.read(id, 1, peer.now, |_| Ok(())).unwrap();
    assert_eq!(peer.one().window, 1460);
}

#[test]
fn acknowledgements_wait_and_small_segments_are_gathered() {
    let (mut peer, id) = Peer::opened();
    assert_eq!(peer.send(0, b"abc"), []);
    let sent = peer.wait(seconds(1));
    assert_eq!((sent.len(), sent[0].0, sent[0].1.flags), (1, milliseconds(40), ACK));
    assert_eq!(peer.send(0, &[1; FULL]), []);
    assert_eq!(peer.send(0, &[1; FULL]).len(), 1);
    // A gap, and what fills it, are told at once.
    let next = peer.next;
    let answers = peer.exchange(ACK, next.wrapping_add(10), peer.expected, &[2; 10]);
    assert_eq!(answers[0].acknowledgement, next);
    let answers = peer.exchange(ACK, next, peer.expected, &[2; 10]);
    assert_eq!(answers[0].acknowledgement, next.wrapping_add(20));
    peer.next = next.wrapping_add(20);

    assert_eq!(peer.write(id, 10)[0].data.len(), 10);
    assert_eq!(peer.write(id, 10), []);
    assert_eq!(peer.write(id, 20), []);
    peer.expected = peer.expected.wrapping_add(10);
    let gathered = peer.send(0, &[]);
    assert_eq!((gathered.len(), gathered[0].data.len()), (1, 30));
}

#[test]
fn the_end_counts_only_after_everything_before_it() {
    let (mut peer, id) = Peer::opened();
    let next = peer.next;
    let answers = peer.exchange(ACK | FIN, next.wrapping_add(3), peer.expected, b"def");
    assert_eq!(answers[0].acknowledgement, next);
    assert_eq!(peer.read(id), Ok(Some(vec![])));
    let answers = peer.exchange(ACK, next, peer.expected, b"abc");
    assert_eq!(answers[0].acknowledgement, next.wrapping_add(7));
    assert_eq!(peer.read(id), Ok(Some(b"abcdef".to_vec())));
    assert_eq!(peer.read(id), Ok(None));
    // The other direction stays open for as long as the program likes.
    peer.next = next.wrapping_add(7);
    peer.wait(seconds(1000));
    assert_eq!(peer.write(id, 5)[0].data.len(), 5);
}

#[test]
fn closing_resets_if_bytes_were_or_are_lost() {
    for arrives_later in [false, true] {
        let (mut peer, id) = Peer::opened();
        if !arrives_later {
            peer.send(0, b"unread");
        }
        peer.stack.close_connection(id, peer.now);
        let sent = peer.take();
        let reset = if arrives_later {
            assert_eq!(sent[0].flags, FIN | ACK);
            peer.send(0, b"late").remove(0)
        } else {
            sent[0].clone()
        };
        assert_eq!((reset.flags & RST, peer.connections()), (RST, 0));
    }
    // A peer that never ends is forgotten after a minute, but not while a program waits.
    for closes in [false, true] {
        let (mut peer, id) = Peer::opened();
        peer.stack.shut_down(id, peer.now).unwrap();
        peer.one();
        peer.expected = peer.expected.wrapping_add(1);
        peer.send(0, &[]);
        if closes {
            peer.stack.close_connection(id, peer.now);
        }
        peer.wait(seconds(61));
        assert_eq!(peer.connections(), u32::from(!closes));
    }
}

/// Asks for a connection from a port. Returns the number that confirms it.
fn begin(peer: &mut Peer, port: u16) -> Option<u32> {
    peer.peer_port = port;
    peer.exchange(SYN, 10, 0, &[]).first().map(|answer| answer.sequence.wrapping_add(1))
}

/// Data can come with the acknowledgement that opens the connection.
fn confirm(peer: &mut Peer, port: u16, number: u32) -> Option<u8> {
    peer.peer_port = port;
    peer.exchange(ACK, 11, number, b"hello").first().map(|answer| answer.flags)
}

#[test]
fn a_burst_that_is_larger_than_the_backlog_loses_no_connection() {
    let mut peer = Peer::new();
    let listener = peer.listen(16);
    let numbers: Vec<_> = (1..=24).map(|port| begin(&mut peer, port).unwrap()).collect();
    for (port, number) in (1..).zip(numbers) {
        assert_ne!(confirm(&mut peer, port, number), Some(RST), "port {port}");
    }
    for port in 1..=24 {
        assert_eq!(peer.stack.accept(listener).unwrap().1, SocketAddress::new(PEER, port));
    }
}

#[test]
fn a_backlog_keeps_open_connections_and_drops_the_oldest_half_open_one() {
    let mut peer = Peer::new();
    let listener = peer.listen(2);
    let count = limits::HALF_OPEN as u16;
    let numbers: Vec<_> = (1..=count + 1).map(|port| begin(&mut peer, port).unwrap()).collect();
    assert_eq!(peer.stack.status(peer.now).half_open, u32::from(count));
    assert_eq!(confirm(&mut peer, 1, numbers[0]), Some(RST));
    assert_ne!(confirm(&mut peer, 3, numbers[2]), Some(RST));
    assert_ne!(confirm(&mut peer, 2, numbers[1]), Some(RST));
    assert_eq!(begin(&mut peer, 100), None);
    assert_eq!(peer.stack.status(peer.now).half_open, u32::from(count) - 2);
    peer.peer_port = 2;
    peer.exchange(RST, 16, 0, &[]);
    let (id, address) = peer.stack.accept(listener).unwrap();
    assert_eq!(address, SocketAddress::new(PEER, 3));
    assert_eq!(peer.read(id), Ok(Some(b"hello".to_vec())));
    assert!(peer.stack.accept(listener).is_none());
    begin(&mut peer, 101).unwrap();
    peer.stack.close_listener(listener, peer.now);
    assert_eq!(peer.take()[0].flags & RST, RST);
    assert_eq!(peer.connections(), 1);
}

#[test]
fn time_wait_gives_way_to_newer_numbers_and_to_need() {
    let mut peer = Peer::new();
    let listener = peer.listen(16);
    let end = |peer: &mut Peer, id| {
        peer.stack.close_connection(id, peer.now);
        peer.one();
        peer.expected = peer.expected.wrapping_add(1);
        peer.send(FIN, &[]);
    };
    let id = peer.open(listener);
    end(&mut peer, id);
    let old = peer.next;
    assert_eq!(peer.exchange(SYN, old.wrapping_sub(50), 0, &[])[0].flags, ACK);
    peer.exchange(RST, old, 0, &[]);
    assert_eq!(peer.connections(), 1);
    peer.now += seconds(1);
    let answers = peer.exchange(SYN, old.wrapping_add(50), 0, &[]);
    assert_eq!(answers[0].flags, SYN | ACK);
    peer.exchange(RST, old.wrapping_add(51), 0, &[]);

    let mut ids = Vec::new();
    for port in 0..limits::CONNECTIONS as u16 {
        peer.peer_port = 5000 + port;
        ids.push(peer.open(listener));
    }
    let target = SocketAddress::new(PEER, 9);
    assert_eq!(peer.stack.connect(SYSTEM_USER, target, peer.now), Err(Error::LimitReached));
    peer.peer_port = 1;
    assert_eq!(peer.exchange(SYN, 1, 0, &[]), []);
    // The connection that ends last is the one that was opened last.
    peer.peer_port = 5000 + limits::CONNECTIONS as u16 - 1;
    end(&mut peer, *ids.last().unwrap());
    assert!(peer.stack.connect(SYSTEM_USER, target, peer.now).is_ok());
    assert_eq!(peer.stack.connect(SYSTEM_USER, target, peer.now), Err(Error::LimitReached));
}

#[test]
fn a_user_leaves_connections_for_others() {
    let mut peer = Peer::new();
    let target = SocketAddress::new(PEER, 9);
    let [first, second] = [FIRST_USER, FIRST_USER + 1];
    let any = SocketAddress::new([0; 4], PORT);
    let listener = peer.stack.listen(first, any, 16).unwrap();
    let accepted = peer.open(listener);
    let number = begin(&mut peer, 5000).unwrap();
    assert_ne!(confirm(&mut peer, 5000, number), Some(RST));
    begin(&mut peer, 5001).unwrap();

    // One that is accepted, one that waits for it and one that is half open.
    for _ in 3..limits::USER_CONNECTIONS {
        peer.stack.connect(first, target, peer.now).unwrap();
    }
    peer.take();
    begin(&mut peer, 5002);
    assert_eq!(peer.stack.status(peer.now).half_open, 1);
    // A program goes before a half-open one.
    peer.stack.connect(first, target, peer.now).unwrap();
    assert_eq!(peer.stack.status(peer.now).half_open, 0);
    assert_eq!(peer.stack.connect(first, target, peer.now), Err(Error::LimitReached));

    let rest = limits::CONNECTIONS - limits::USER_CONNECTIONS;
    let others: Vec<_> =
        (0..rest).map(|_| peer.stack.connect(second, target, peer.now).unwrap()).collect();
    assert_eq!(peer.stack.connect(second, target, peer.now), Err(Error::LimitReached));
    // An end makes room for the same user only.
    peer.stack.close_connection(others[0], peer.now);
    assert_eq!(peer.stack.connect(first, target, peer.now), Err(Error::LimitReached));
    peer.stack.close_connection(accepted, peer.now);
    assert!(peer.stack.connect(first, target, peer.now).is_ok());
}

#[test]
fn numbers_and_ports_differ_between_seeds_and_connections() {
    let start = |seed: u8, stirred: &[u8]| {
        let mut peer = Peer::at(seed, Duration::ZERO);
        peer.stack.stir(stirred);
        let numbers = [9, 9, 10].map(|port| {
            peer.stack.connect(SYSTEM_USER, SocketAddress::new(PEER, port), peer.now).unwrap();
            let segment = peer.one();
            (segment.sequence, peer.own_port)
        });
        assert!(numbers[0].0.abs_diff(numbers[1].0) > 1000 && numbers[0].1 != numbers[1].1);
        assert!(numbers[1].0.abs_diff(numbers[2].0) > 1000);
        numbers
    };
    assert_eq!(start(1, &[]), start(1, &[]));
    assert_ne!(start(1, &[]), start(2, &[]));
    assert_ne!(start(1, &[]), start(1, &[0]));
}

#[test]
fn an_acknowledgement_counts_at_the_edge_of_the_window() {
    let (mut peer, id) = Peer::opened();
    peer.write(id, 10);
    // A peer whose data fills our window acknowledges with the number after it.
    let edge = peer.next.wrapping_add(32_768);
    assert_eq!(peer.exchange(ACK, edge, peer.expected.wrapping_add(10), &[]), []);
    peer.expected = peer.expected.wrapping_add(10);
    assert_eq!(peer.wait(seconds(100)), []);
}

#[test]
fn acknowledgements_stay_inside_a_closed_window() {
    let (mut peer, id) = Peer::opened();
    // After a probe that had no room, the number is still the one that the peer expects.
    peer.window = 0;
    peer.send(0, &[]);
    peer.write(id, 10);
    assert_eq!(peer.wait(milliseconds(400)).len(), 1);
    peer.send(0, &[1; 1460]);
    assert_eq!(peer.send(0, &[1; 1460])[0].sequence, peer.expected);
}

#[test]
fn an_end_before_data_that_is_here_already_is_not_believed() {
    let (mut peer, id) = Peer::opened();
    let (next, expected) = (peer.next, peer.expected);
    peer.exchange(ACK, next.wrapping_add(5), expected, b"fghij");
    peer.exchange(ACK | FIN, next.wrapping_add(2), expected, b"c");
    peer.exchange(ACK, next, expected, b"abcde");
    assert_eq!(peer.read(id), Ok(Some(b"abcdefghij".to_vec())));
    assert_eq!(peer.read(id), Ok(Some(vec![])));
}

#[test]
fn a_slow_peer_still_gets_all_that_was_written_before_the_close() {
    let (mut peer, id) = Peer::opened();
    peer.window = 1000;
    peer.send(0, &[]);
    peer.write(id, 4000);
    peer.stack.close_connection(id, peer.now);
    for _ in 0..4 {
        peer.wait(seconds(50));
        peer.expected = peer.expected.wrapping_add(1000);
        assert!(peer.send(0, &[]).iter().all(|segment| segment.flags & RST == 0));
    }
    let end = peer.expected.wrapping_add(1);
    peer.exchange(ACK | FIN, peer.next, end, &[]);
    assert_eq!(peer.stack.status(peer.now).connections, 1);
    let sent = peer.wait(seconds(61));
    assert!(sent.is_empty() && peer.connections() == 0);
}

#[test]
fn segments_that_were_sent_twice_are_not_measured() {
    let (mut peer, id) = Peer::opened();
    peer.write(id, 10);
    assert_eq!(peer.wait(milliseconds(850)).len(), 1);
    peer.expected = peer.expected.wrapping_add(10);
    peer.send(0, &[]);
    peer.write(id, 10);
    assert_eq!(peer.wait(milliseconds(300)).len(), 1);
}
