//! The resolver against name servers written by hand.

use std::time::Duration;

use abi::{Error, RawNetworkConfiguration};
use netstack::{QUERIES, QueryId, Stack};

use crate::link::{OWN, milliseconds, seconds, static_configuration};
use crate::packets::{Datagram, OWN_HARDWARE, arp_frame, read_udp, sent_frames, udp_frame};

const SERVERS: [[u8; 4]; 3] = [[10, 0, 0, 2], [10, 0, 0, 3], [10, 0, 0, 4]];
const ADDRESS: u16 = 1;
const ALIAS: u16 = 5;

struct Network {
    stack: Stack,
    now: Duration,
}

/// A name in the format of messages.
fn name(text: &str) -> Vec<u8> {
    let labels =
        text.split('.').flat_map(|label| [&[label.len() as u8], label.as_bytes()].concat());
    labels.chain([0]).collect()
}

fn record(owner: &str, kind: u16, lifetime: u32, data: &[u8]) -> Vec<u8> {
    let length = (data.len() as u16).to_be_bytes();
    let fields = [&kind.to_be_bytes()[..], &[0, 1], &lifetime.to_be_bytes(), &length].concat();
    [name(owner), fields, data.to_vec()].concat()
}

fn response(question: &[u8], code: u8, records: &[Vec<u8>]) -> Vec<u8> {
    let mut data = question.to_vec();
    data[2] = 0x81;
    data[3] = 0x80 | code;
    data[7] = records.len() as u8;
    [data, records.concat()].concat()
}

impl Network {
    fn new() -> Self {
        let mut stack = Stack::new([5; 32]);
        stack.attach_card(OWN_HARDWARE);
        stack.set_link(true, Duration::ZERO);
        let configuration =
            RawNetworkConfiguration { name_servers: SERVERS, ..static_configuration(OWN) };
        stack.configure(&configuration, Duration::ZERO).unwrap();
        Self { stack, now: Duration::ZERO }
    }

    fn questions(&mut self) -> Vec<Datagram> {
        let mut questions = Vec::new();
        loop {
            let frames = sent_frames(&mut self.stack, self.now);
            if frames.is_empty() {
                return questions;
            }
            for frame in frames {
                if let Some(question) = read_udp(&frame) {
                    questions.push(question);
                } else {
                    let asked = frame[38..42].try_into().unwrap();
                    self.stack.receive_frame(&arp_frame(2, asked, OWN), self.now);
                }
            }
        }
    }

    fn question(&mut self) -> Datagram {
        let mut questions = self.questions();
        assert_eq!(questions.len(), 1);
        questions.remove(0)
    }

    fn start(&mut self, text: &str) -> QueryId {
        self.stack.start_query(text, self.now).unwrap()
    }

    fn answer(&mut self, question: &Datagram, code: u8, records: &[Vec<u8>]) {
        let data = response(&question.data, code, records);
        self.stack.receive_frame(&udp_frame(question.to, question.from, &data), self.now);
    }

    fn result(&self, id: QueryId) -> Option<Result<Vec<[u8; 4]>, Error>> {
        self.stack.query_result(id).map(|result| result.map(|found| found.as_slice().to_vec()))
    }
}

#[test]
fn names_are_found_and_remembered_for_their_lifetime() {
    let mut network = Network::new();
    let id = network.start("WWW.Example.org.");
    let question = network.question();
    assert_eq!(question.to, (SERVERS[0], 53));
    let expected = [&[1, 0, 0, 1, 0, 0, 0, 0, 0, 0][..], &name("www.example.org"), &[0, 1, 0, 1]];
    assert_eq!(question.data[2..], expected.concat());
    assert_eq!(network.result(id), None);
    let records: Vec<_> = (0..10)
        .map(|last| record("www.EXAMPLE.org", ADDRESS, 100 + last, &[1, 2, 3, last as u8]))
        .collect();
    network.answer(&question, 0, &records);
    let found: Vec<_> = (0..8).map(|last| [1, 2, 3, last]).collect();
    assert_eq!(network.result(id), Some(Ok(found.clone())));
    assert_eq!(network.stack.take_changes().queries().collect::<Vec<_>>(), [id.index()]);
    network.stack.end_query(id);
    network.now += seconds(99);
    let id = network.start("www.example.org");
    assert_eq!(network.result(id), Some(Ok(found)));
    network.now += seconds(1);
    let id = network.start("www.example.org");
    assert_eq!(network.result(id), None);
}

#[test]
fn some_names_need_no_server() {
    let mut stack = Stack::new([1; 32]);
    let mut find = |text: &str| {
        let id = stack.start_query(text, Duration::ZERO)?;
        let result = stack.query_result(id).unwrap();
        stack.end_query(id);
        result.map(|found| found.as_slice().to_vec())
    };
    assert_eq!(find("localhost"), Ok(vec![[127, 0, 0, 1]]));
    assert_eq!(find("LocalHost."), Ok(vec![[127, 0, 0, 1]]));
    assert_eq!(find("192.168.1.255"), Ok(vec![[192, 168, 1, 255]]));
    let long_label = format!("{}.org", "a".repeat(64));
    let bad = [
        "",
        ".",
        "a..b",
        ".a",
        "a b",
        "ä.org",
        "1.2.3",
        "1.2.3.4.5",
        "1.2.3.256",
        "+1.2.3.4",
        "a.1",
        &long_label,
    ];
    for text in bad {
        assert_eq!(find(text), Err(Error::InvalidArgument), "{text:?}");
    }
    let labels = ["a".repeat(63), "b".repeat(63), "c".repeat(63), "d".repeat(61)];
    assert_eq!(find(&labels.join(".")), Err(Error::NoNetwork));
    assert_eq!(find(&format!("{}d", labels.join("."))), Err(Error::TooLong));
    assert_eq!(find("a_b-c.org"), Err(Error::NoNetwork));
}

#[test]
fn servers_are_asked_in_turn_until_one_helps() {
    let mut network = Network::new();
    let id = network.start("a.b");
    let mut seen = Vec::new();
    for attempt in 0..6 {
        let question = network.question();
        assert_eq!(question.to.0, SERVERS[attempt % 3]);
        seen.push((question.from.1, question.data[..2].to_vec()));
        network.now += milliseconds(1999);
        assert!(network.questions().is_empty());
        network.now += milliseconds(1);
    }
    assert!((0..6).all(|first| (first + 1..6).all(|second| seen[first] != seen[second])));
    assert!(network.questions().is_empty());
    assert_eq!(network.result(id), Some(Err(Error::TimedOut)));
    assert_eq!(network.stack.next_deadline(network.now), None);

    let id = network.start("a.b");
    let question = network.question();
    network.answer(&question, 2, &[]);
    let question = network.question();
    assert_eq!(question.to.0, SERVERS[1]);
    network.answer(&question, 3, &[]);
    assert_eq!(network.result(id), Some(Err(Error::NoSuchName)));
    let id = network.start("a.b");
    let question = network.question();
    network.answer(&question, 0, &[]);
    assert_eq!(network.result(id), Some(Err(Error::NoSuchName)));
}

#[test]
fn aliases_are_followed_in_any_order_and_not_for_ever() {
    let mut network = Network::new();
    let id = network.start("one.org");
    let question = network.question();
    let records = [
        record("three.org", ADDRESS, 50, &[3; 4]),
        record("other.org", ADDRESS, 50, &[9; 4]),
        record("two.org", ALIAS, 7, &name("three.org")),
        record("one.org", ALIAS, 60, &name("two.org")),
    ];
    network.answer(&question, 0, &records);
    assert_eq!(network.result(id), Some(Ok(vec![[3; 4]])));
    network.now += seconds(7);
    let id = network.start("one.org");
    let question = network.question();
    network.answer(&question, 0, &[record("one.org", ALIAS, 60, &name("far.net"))]);
    let question = network.question();
    assert!(question.data.windows(9).any(|part| part == name("far.net")));
    network.answer(&question, 0, &[record("far.net", ADDRESS, 60, &[4; 4])]);
    assert_eq!(network.result(id), Some(Ok(vec![[4; 4]])));

    // A circle within an answer, and names that lead on and on.
    let id = network.start("x.org");
    let circle =
        [record("x.org", ALIAS, 9, &name("y.org")), record("y.org", ALIAS, 9, &name("x.org"))];
    for _ in 0..6 {
        let question = network.question();
        network.answer(&question, 0, &circle);
    }
    assert!(network.questions().is_empty());
    assert_eq!(network.result(id), Some(Err(Error::TimedOut)));
    let id = network.start("n0.org");
    let mut highest = 0;
    while network.result(id).is_none() {
        for question in network.questions() {
            let number = question.data[14] - b'0';
            highest = highest.max(number);
            let next = name(&format!("n{}.org", number + 1));
            network.answer(&question, 0, &[record(&format!("n{number}.org"), ALIAS, 9, &next)]);
        }
        network.now += milliseconds(1);
        assert!(network.now < seconds(60));
    }
    assert_eq!((network.result(id), highest), (Some(Err(Error::TimedOut)), 8));
}

#[test]
fn forged_answers_change_nothing() {
    let mut network = Network::new();
    let id = network.start("bank.org");
    let question = network.question();
    let good = response(&question.data, 0, &[record("bank.org", ADDRESS, 9, &[6; 4])]);
    let (server, client) = (question.to, question.from);
    let with = |place: usize, value: u8| {
        let mut data = good.clone();
        data[place] = value;
        data
    };
    let forged = [
        udp_frame((SERVERS[1], 53), client, &good),
        udp_frame((server.0, 54), client, &good),
        udp_frame(server, (client.0, client.1 ^ 1), &good),
        udp_frame(server, client, &with(0, good[0] ^ 1)),
        udp_frame(server, client, &with(1, good[1] ^ 1)),
        udp_frame(server, client, &with(2, 1)),
        udp_frame(server, client, &with(5, 2)),
        udp_frame(server, client, &with(14, b'x')),
        udp_frame(server, client, &with(23, 28)),
    ];
    for frame in &forged {
        network.stack.receive_frame(frame, network.now);
        assert_eq!(network.result(id), None);
    }
    network.stack.receive_frame(&udp_frame(server, client, &good), network.now);
    assert_eq!(network.result(id), Some(Ok(vec![[6; 4]])));
}

#[test]
fn compressed_names_end_and_broken_answers_do_no_harm() {
    let mut network = Network::new();
    let fields = [0, 1, 0, 1, 0, 0, 0, 0, 0, 4, 7, 7, 7, 7];
    let end = 12 + name("a.org").len() as u8 + 4;
    let itself = vec![0xc0, end];
    let forward = vec![0xc0, end + 2];
    let circle = vec![1, b'x', 0xc0, end];
    let owners = [(itself, false), (forward, false), (circle, false), (vec![0xc0, 12], true)];
    for (owner, is_valid) in owners {
        let id = network.start("a.org");
        let question = network.question();
        let record = [owner, fields.to_vec()].concat();
        let mut data = response(&question.data, 0, &[record]);
        // The count says more than there is.
        data[6] = 255;
        network.stack.receive_frame(&udp_frame(question.to, question.from, &data), network.now);
        let expected = if is_valid { Ok(vec![[7; 4]]) } else { Err(Error::NoSuchName) };
        assert_eq!(network.result(id), Some(expected));
        network.stack.end_query(id);
        for length in 0..data.len() {
            let id = network.start("a.org");
            let question = network.question();
            data[..2].copy_from_slice(&question.data[..2]);
            let frame = udp_frame(question.to, question.from, &data[..length]);
            network.stack.receive_frame(&frame, network.now);
            let expected = (length >= usize::from(end)).then_some(Err(Error::NoSuchName));
            assert_eq!(network.result(id), expected, "length {length}");
            network.stack.end_query(id);
        }
    }
    // A pointer may only go back, even if the right name is there.
    let id = network.start("a.org");
    let question = network.question();
    let later = end + 2 + fields.len() as u8;
    network.answer(&question, 0, &[[&[0xc0, later], &fields[..], &name("a.org")].concat()]);
    assert_eq!(network.result(id), Some(Err(Error::NoSuchName)));
}

#[test]
fn queries_have_a_limit_and_end_with_the_configuration() {
    let mut network = Network::new();
    let ids: Vec<_> = (0..QUERIES).map(|index| network.start(&format!("n{index}.org"))).collect();
    let more = network.stack.start_query("more.org", network.now);
    assert_eq!(more, Err(Error::LimitReached));
    network.stack.end_query(ids[3]);
    assert_eq!(network.start("more.org"), ids[3]);
    network.questions();
    network.stack.configure(&RawNetworkConfiguration::default(), network.now).unwrap();
    assert!(ids.iter().all(|id| network.result(*id) == Some(Err(Error::NoNetwork))));
    assert_eq!(network.stack.take_changes().queries().count(), QUERIES);
}
