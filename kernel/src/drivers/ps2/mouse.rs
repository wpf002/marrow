//! The mouse, touchpad or pointing stick behind the second port. Touchpads act as a mouse there.

use super::requests::{Next, Requests};
use crate::drivers::input::MouseReport;
use crate::time::Instant;
use core::time::Duration;

const RESET: u8 = 0xff;
const SET_RATE: u8 = 0xf3;
const IDENTIFY: u8 = 0xf2;
const START_REPORTS: u8 = 0xf4;
const SELF_TEST_PASSED: u8 = 0xaa;
/// Follows the self test, also when somebody plugs a mouse in.
const PLAIN_MOUSE: u8 = 0;
const MOUSE_WITH_WHEEL: u8 = 3;
const RATE: u8 = 100;
/// A mouse with a wheel tells so after these three rates, and adds a byte to its packets from then on.
const START: [u8; 10] =
    [SET_RATE, 200, SET_RATE, 100, SET_RATE, 80, IDENTIFY, SET_RATE, RATE, START_REPORTS];

/// The specification allows 750 ms for the self test.
const SELF_TEST_TIME: Duration = Duration::from_secs(1);
/// The bytes of a packet follow each other within a few milliseconds.
const LONGEST_GAP: Duration = Duration::from_millis(300);

const ALWAYS_SET: u8 = 1 << 3;
const RIGHT_IS_NEGATIVE: u8 = 1 << 4;
const UP_IS_NEGATIVE: u8 = 1 << 5;
const OVERFLOW: u8 = 0b11 << 6;
const BUTTONS: u8 = 0b111;
/// As far as one packet can turn the wheel.
const MOST_WHEEL_STEPS: i8 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Waits for the end of the self test, or for somebody who plugs a mouse in.
    Silent,
    Starting,
    Reporting,
}

pub struct Mouse {
    requests: Requests,
    state: State,
    /// When the mouse is started although it hasn't said that its self test is over.
    starts_at: Option<Instant>,
    expects_identity: bool,
    has_wheel: bool,
    /// The bytes of a packet that isn't complete.
    packet: [u8; 4],
    length: usize,
    last_byte_at: Option<Instant>,
}

impl Mouse {
    /// Begins with a reset. A port without a mouse stays silent.
    pub fn new() -> Self {
        let mut requests = Requests::new();
        requests.restart_with(&[RESET]);
        Self {
            requests,
            state: State::Silent,
            starts_at: None,
            expects_identity: false,
            has_wheel: false,
            packet: [0; 4],
            length: 0,
            last_byte_at: None,
        }
    }

    pub fn is_reporting(&self) -> bool {
        self.state == State::Reporting
    }

    /// The next byte for the mouse, if it is time for one.
    pub fn next_request(&mut self, now: Instant) -> Option<u8> {
        if self.starts_at.is_some_and(|start| start <= now) {
            self.start();
        }
        match self.requests.next(now) {
            Next::Send(byte) => Some(byte),
            // A simple mouse may refuse the rates, but still reports.
            Next::Failed(byte) if self.state == State::Starting && byte != START_REPORTS => {
                self.expects_identity = false;
                self.requests.restart_with(&[START_REPORTS]);
                None
            }
            Next::Failed(_) => {
                self.state = State::Silent;
                None
            }
            Next::Nothing => None,
        }
    }

    fn start(&mut self) {
        self.state = State::Starting;
        self.starts_at = None;
        self.expects_identity = false;
        self.has_wheel = false;
        self.length = 0;
        self.requests.restart_with(&START);
    }

    /// Takes the next byte from the mouse.
    pub fn take(&mut self, byte: u8, now: Instant) -> Option<MouseReport> {
        let is_late = self.last_byte_at.is_some_and(|last| last + LONGEST_GAP < now);
        self.last_byte_at = Some(now);
        if is_late {
            self.length = 0;
        }
        if core::mem::take(&mut self.expects_identity) {
            self.has_wheel = byte == MOUSE_WITH_WHEEL;
            return None;
        }
        match self.requests.take(byte, now) {
            Ok(acknowledged) => {
                self.go_on_after(acknowledged?, now);
                None
            }
            Err(byte) if self.is_reporting() => self.take_packet_byte(byte),
            Err(byte) => {
                self.look_for_self_test(byte);
                None
            }
        }
    }

    fn go_on_after(&mut self, acknowledged: u8, now: Instant) {
        match acknowledged {
            RESET => self.starts_at = Some(now + SELF_TEST_TIME),
            IDENTIFY => self.expects_identity = true,
            START_REPORTS => {
                self.state = State::Reporting;
                self.length = 0;
            }
            _ => {}
        }
    }

    fn look_for_self_test(&mut self, byte: u8) {
        if self.length == 1 && byte == PLAIN_MOUSE {
            self.start();
        } else {
            self.length = usize::from(byte == SELF_TEST_PASSED);
        }
    }

    fn take_packet_byte(&mut self, byte: u8) -> Option<MouseReport> {
        if self.length == 0 && byte & ALWAYS_SET == 0 {
            return None;
        }
        self.packet[self.length] = byte;
        self.length += 1;
        // As a packet this would be a movement that is too far to count.
        if self.packet[..self.length] == [SELF_TEST_PASSED, PLAIN_MOUSE] {
            self.start();
            return Some(MouseReport::default());
        }
        if self.length < if self.has_wheel { 4 } else { 3 } {
            return None;
        }
        self.length = 0;
        Some(self.read_packet())
    }

    fn read_packet(&self) -> MouseReport {
        let [flags, right, up, wheel] = self.packet;
        let distance = |byte: u8, sign: u8| {
            i32::from(byte) - if flags & sign != 0 { 1 << u8::BITS } else { 0 }
        };
        let (right, up) = if flags & OVERFLOW == 0 {
            (distance(right, RIGHT_IS_NEGATIVE), distance(up, UP_IS_NEGATIVE))
        } else {
            (0, 0)
        };
        let wheel = if self.has_wheel {
            wheel.cast_signed().clamp(-MOST_WHEEL_STEPS, MOST_WHEEL_STEPS)
        } else {
            0
        };
        MouseReport { buttons: flags & BUTTONS, right, down: -up, wheel: wheel.into() }
    }
}

impl Default for Mouse {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACKNOWLEDGED: u8 = 0xfa;
    const REFUSED: u8 = 0xfe;

    fn at(milliseconds: u64) -> Instant {
        Instant::from_nanoseconds(milliseconds * 1_000_000)
    }

    /// Lets a device with this identity answer until the driver has nothing more to send.
    fn converse(mouse: &mut Mouse, identity: u8, now: u64) -> Vec<u8> {
        let mut sent = Vec::new();
        while let Some(byte) = mouse.next_request(at(now)) {
            sent.push(byte);
            assert_eq!(mouse.take(ACKNOWLEDGED, at(now)), None);
            match byte {
                RESET => {
                    assert_eq!(mouse.take(SELF_TEST_PASSED, at(now)), None);
                    assert_eq!(mouse.take(PLAIN_MOUSE, at(now)), None);
                }
                IDENTIFY => assert_eq!(mouse.take(identity, at(now)), None),
                _ => {}
            }
        }
        sent
    }

    fn started(identity: u8) -> Mouse {
        let mut mouse = Mouse::new();
        let sent = converse(&mut mouse, identity, 0);
        assert_eq!(sent, [&[RESET][..], &START].concat());
        assert!(mouse.is_reporting());
        mouse
    }

    fn feed(mouse: &mut Mouse, bytes: &[u8], now: u64) -> Vec<MouseReport> {
        bytes.iter().filter_map(|&byte| mouse.take(byte, at(now))).collect()
    }

    #[test]
    fn packets_with_and_without_a_wheel_are_read() {
        let mut plain = started(0);
        let expected = MouseReport { buttons: 0b101, right: 3, down: -4, wheel: 0 };
        assert_eq!(feed(&mut plain, &[0b1101, 3, 4], 1), [expected]);
        let mut wheeled = started(3);
        let expected = MouseReport { buttons: 0, right: -256, down: 1, wheel: -1 };
        assert_eq!(feed(&mut wheeled, &[0b11_1000, 0, 0xff, 0xff], 1), [expected]);
        assert_eq!(feed(&mut wheeled, &[8, 0, 0, 0x7f], 1)[0].wheel, 8);
    }

    #[test]
    fn a_movement_beyond_the_range_does_not_count_but_its_buttons_do() {
        let mut mouse = started(0);
        let expected = MouseReport { buttons: 1, ..MouseReport::default() };
        assert_eq!(feed(&mut mouse, &[0b0100_1001, 9, 9], 1), [expected]);
    }

    #[test]
    fn lost_bytes_cost_no_more_than_a_packet_or_a_pause() {
        let mut mouse = started(0);
        // The first byte of this packet is missing.
        assert_eq!(feed(&mut mouse, &[1, 2], 1), []);
        assert_eq!(feed(&mut mouse, &[8, 1, 2], 2).len(), 1);
        assert_eq!(feed(&mut mouse, &[8, 1], 3), []);
        let after_pause = feed(&mut mouse, &[8, 5, 0], 400);
        assert_eq!(after_pause, [MouseReport { right: 5, ..MouseReport::default() }]);
    }

    #[test]
    fn a_mouse_that_is_plugged_in_is_started_with_its_buttons_up() {
        let mut mouse = started(3);
        assert_eq!(feed(&mut mouse, &[9, 0, 0, 0], 1)[0].buttons, 1);
        assert_eq!(feed(&mut mouse, &[SELF_TEST_PASSED, 0], 2000), [MouseReport::default()]);
        assert!(!mouse.is_reporting());
        assert_eq!(converse(&mut mouse, 0, 2000), START);
        assert_eq!(feed(&mut mouse, &[8, 1, 0], 2001).len(), 1);
    }

    #[test]
    fn a_missing_mouse_gets_three_resets_and_can_come_later() {
        let mut mouse = Mouse::new();
        let sent = (0..100).filter_map(|step| mouse.next_request(at(step * 100))).count();
        assert_eq!(sent, 3);
        assert_eq!(feed(&mut mouse, &[SELF_TEST_PASSED, PLAIN_MOUSE], 20_000), []);
        assert_eq!(converse(&mut mouse, 3, 20_000), START);
        assert!(mouse.is_reporting() && mouse.has_wheel);
    }

    #[test]
    fn a_mouse_that_knows_no_rates_or_ends_no_self_test_still_reports() {
        let mut mouse = Mouse::new();
        assert_eq!(mouse.next_request(at(0)), Some(RESET));
        mouse.take(ACKNOWLEDGED, at(0));
        assert_eq!(mouse.next_request(at(999)), None);
        let mut refused = 0;
        for step in 0..20 {
            match mouse.next_request(at(1000 + step)) {
                Some(START_REPORTS) => {
                    mouse.take(ACKNOWLEDGED, at(1000 + step));
                }
                Some(_) => {
                    mouse.take(REFUSED, at(1000 + step));
                    refused += 1;
                }
                None => {}
            }
        }
        assert_eq!(refused, 3);
        assert!(mouse.is_reporting());
    }

    #[test]
    fn no_bytes_confuse_it_for_good() {
        let mut generator = 1_u32;
        for round in 0..200 {
            let mut mouse = started(if round % 2 == 0 { 3 } else { 0 });
            for _ in 0..200 {
                generator = generator.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                mouse.take((generator >> 24) as u8, at(1));
            }
            // Plugging it in again always works.
            feed(&mut mouse, &[SELF_TEST_PASSED, PLAIN_MOUSE], 5000);
            let has_wheel_byte = if mouse.is_reporting() { mouse.has_wheel } else { false };
            assert!(!has_wheel_byte);
            converse(&mut mouse, 0, 5000);
            assert_eq!(feed(&mut mouse, &[8, 7, 0], 6000).len(), 1);
        }
    }
}
