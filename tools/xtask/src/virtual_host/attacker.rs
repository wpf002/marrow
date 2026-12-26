//! Forges frames of the host. It sees all that the two send each other, which is more than most
//! attackers do, but never sends what only the host could: the exact number for a reset.

use random::Random;

use super::frames::{self, ACK, ARP, Address, Datagram, IPV4, PSH, RST, SYN, Segment, Way};
use super::services::{self, DNS_SERVER};
use super::{GUEST, HOST};

/// Where the forged answers lead.
pub const TRAP: Address = [10, 0, 3, 66];
const TRAP_HARDWARE: [u8; 6] = [6, 0, 0, 0, 0, 66];
/// One in so many segments of the host has forged ones in front.
const SEGMENT_INTERVAL: u32 = 10;
/// Real frames that random ones are made from.
const REMEMBERED: usize = 64;

pub struct Attacker {
    random: Random,
    segments: u32,
    remembered: Vec<Vec<u8>>,
    /// Attacks on a question, on a lease and on a connection.
    pub counts: [u32; 3],
}

impl Attacker {
    pub fn new() -> Self {
        let random = Random::new(0x006d_6172_726f_7721);
        Self { random, segments: 0, remembered: Vec::new(), counts: [0; 3] }
    }

    /// What arrives before the answer to a question of the guest.
    pub fn before_answer(&mut self, way: Way, question: &Datagram) -> Vec<Vec<u8>> {
        if question.to.1 == DNS_SERVER {
            self.counts[0] += 1;
            forged_names(way, question)
        } else {
            self.counts[1] += 1;
            let mut message = question.data.clone();
            message[4] ^= 1;
            [services::OFFER, services::ACKNOWLEDGE, services::REFUSE]
                .map(|kind| services::dhcp_answer(way, &message, kind, 1))
                .into()
        }
    }

    /// What arrives before a frame of the host.
    pub fn before_frame(&mut self, way: Way, frame: &[u8]) -> Vec<Vec<u8>> {
        if self.remembered.len() < REMEMBERED {
            self.remembered.push(frame.to_vec());
        } else {
            let place = self.random.below(REMEMBERED as u64) as usize;
            self.remembered[place] = frame.to_vec();
        }
        let Some(segment) = frames::read_tcp(frame) else { return Vec::new() };
        self.segments += 1;
        // The number of a repeated FIN and one more would be exact.
        let is_plain = segment.flags & !PSH == ACK;
        if !is_plain || !self.segments.is_multiple_of(SEGMENT_INTERVAL) {
            return Vec::new();
        }
        self.counts[2] += 1;
        forged_segments(way, &segment)
    }

    /// Frames of any content, and real ones with changes.
    pub fn garbage(&mut self, way: Way, count: usize) -> Vec<Vec<u8>> {
        (0..count).map(|_| self.garbage_frame(way)).collect()
    }

    fn garbage_frame(&mut self, way: Way) -> Vec<u8> {
        const LONGEST: u64 = 1500;
        if self.random.below(2) == 0 && !self.remembered.is_empty() {
            let place = self.random.below(self.remembered.len() as u64) as usize;
            let mut frame = self.remembered[place].clone();
            for _ in 0..=self.random.below(4) {
                let place = 14 + self.random.below(frame.len() as u64 - 14) as usize;
                frame[place] = self.random.next_number() as u8;
            }
            let length = if self.random.below(4) == 0 {
                14 + self.random.below(frame.len() as u64 - 14)
            } else {
                frame.len() as u64
            };
            frame.truncate(length as usize);
            return frame;
        }
        let kind = [IPV4, ARP, [0x86, 0xdd]][self.random.below(3) as usize];
        let length = self.random.below(LONGEST + 1);
        let mut packet: Vec<u8> = (0..length).map(|_| self.random.next_number() as u8).collect();
        if kind == IPV4 && packet.len() >= 20 && self.random.below(4) > 0 {
            // Gets further than the check of the header.
            let protocol = [frames::ICMP, frames::TCP, frames::UDP][self.random.below(3) as usize];
            return frames::ipv4(way, HOST, GUEST, protocol, &packet[20..]);
        }
        packet.splice(..0, [&way.to[..], &way.from, &kind].concat());
        packet
    }
}

fn forged_names(way: Way, question: &Datagram) -> Vec<Vec<u8>> {
    let Some(answer) = services::dns_response(&question.data, TRAP) else { return Vec::new() };
    let (server, client) = (question.to, question.from);
    let mut wrong_number = answer.clone();
    wrong_number[1] ^= 1;
    let mut wrong_name = answer.clone();
    wrong_name[13] ^= 1;
    vec![
        frames::udp(way, server, client, &wrong_number),
        frames::udp(way, server, client, &wrong_name),
        frames::udp(way, server, (client.0, client.1 ^ 1), &answer),
        frames::udp(way, (server.0, server.1 + 1), client, &answer),
        frames::udp(way, (TRAP, server.1), client, &answer),
    ]
}

fn forged_segments(way: Way, segment: &Segment) -> Vec<Vec<u8>> {
    /// More than any window.
    const FAR: u32 = 200_000;
    const FALSE_DATA: [u8; 100] = [b'X'; 100];
    let forge = |flags: u8, distance: u32, data: &[u8]| {
        let sequence = segment.sequence.wrapping_add(distance);
        frames::tcp(way, &Segment { flags, sequence, ..*segment }, data)
    };
    let of_guest = Segment {
        from: segment.to,
        to: segment.from,
        sequence: segment.acknowledgement,
        acknowledgement: segment.sequence,
        flags: ACK,
    };
    let too_new = segment.acknowledgement.wrapping_add(FAR);
    let trap = Way { from: TRAP_HARDWARE, ..way };
    vec![
        forge(RST, FAR, &[]),
        forge(RST, 1, &[]),
        forge(RST | ACK, 1, &[]),
        forge(SYN, 0, &[]),
        forge(SYN, 1, &[]),
        forge(ACK, FAR, &FALSE_DATA),
        frames::tcp(way, &Segment { acknowledgement: too_new, ..*segment }, &FALSE_DATA),
        frames::unreachable(way, &of_guest),
        frames::arp_reply(trap, HOST, GUEST),
    ]
}
