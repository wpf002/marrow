//! Exchanges frames with the host, which runs the same script from the other side.

use super::drivers::is_low_memory_used_up;
use super::load::Load;
use crate::drivers::frame_queue;
use crate::drivers::network::{LARGEST_FRAME, LinkState, NetworkDevice, SendError};
use crate::drivers::registry::network_devices;
use crate::error;
use crate::log::{self, Level};
use crate::task;
use crate::time;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use core::time::Duration;

// These, the lines that are logged and the contents of frames are mirrored in
// `tools/xtask/src/cases/network.rs`.
const READY: &str = "network: ready";
const READY_FOR_MALFORMED: &str = "network: ready for malformed frames";
const READY_FOR_FLOOD: &str = "network: ready for a flood";
const WAITING_FOR_LINK_DOWN: &str = "network: waiting for the link to go down";
const WAITING_FOR_LINK_UP: &str = "network: waiting for the link to come up";
const LINK_IS_UP: &str = "network: the link is up";
const ECHO_COUNT: u32 = 8000;
const BURST_COUNT: u32 = 8000;
const FLOOD_COUNT: u32 = 2000;
const LAST_ECHO_COUNT: u32 = 1000;
const LOAD_COUNT: u32 = 5000;
const ETHERNET_TYPE: [u8; 2] = [0x88, 0xb5];
const LENGTHS: [usize; 8] = [14, 59, 60, 1514, 15, 1513, 61, 0];

const TIME_LIMIT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Marks a frame, so that one from an earlier part of the test is not mistaken for it.
#[derive(Clone, Copy)]
enum Part {
    Echo = 1,
    Burst = 2,
    AfterMalformed = 3,
    Flood = 4,
    LastEcho = 5,
}

/// Fills `buffer` with the frame that has this number, and returns its length.
fn build_frame(
    buffer: &mut [u8; LARGEST_FRAME],
    receiver: [u8; 6],
    part: Part,
    number: u32,
) -> usize {
    const MULTIPLIER: u32 = 0x9e37_79b1;
    let length = match LENGTHS[number as usize % LENGTHS.len()] {
        0 => 14 + number as usize * 37 % 1501,
        length => length,
    };
    for (index, byte) in buffer[..length].iter_mut().enumerate() {
        *byte = ((number ^ index as u32).wrapping_mul(MULTIPLIER) >> 24) as u8;
    }
    buffer[..6].copy_from_slice(&receiver);
    buffer[6..8].copy_from_slice(&[0x06, part as u8]);
    buffer[8..12].copy_from_slice(&number.to_be_bytes());
    buffer[12..14].copy_from_slice(&ETHERNET_TYPE);
    length
}

const HOST: [u8; 6] = [0x06, 0, 0, 0, 0, 1];

struct Exchange {
    card: Arc<dyn NetworkDevice>,
    sent: u64,
    received: u64,
}

pub fn network() -> bool {
    run(|exchange| {
        exchange.echo(Part::Echo, ECHO_COUNT)?;
        exchange.send_burst(BURST_COUNT)?;
        exchange.survive_malformed_frames()?;
        exchange.survive_flood()?;
        exchange.follow_link()?;
        exchange.echo(Part::LastEcho, LAST_ECHO_COUNT)?;
        exchange.check_counters(u64::from(FLOOD_COUNT) - frame_queue::CAPACITY as u64)
    })
}

pub fn network_under_load() -> bool {
    let Some(load) = Load::start() else { return false };
    let is_right = run(|exchange| {
        exchange.echo(Part::Echo, LOAD_COUNT)?;
        exchange.send_burst(LOAD_COUNT)?;
        exchange.check_counters(0)
    });
    load.stop() && is_right
}

pub fn network_under_load_high() -> bool {
    is_low_memory_used_up() && network_under_load()
}

fn run(script: impl FnOnce(&mut Exchange) -> Result<(), String>) -> bool {
    let cards = network_devices();
    let [card] = cards.as_slice() else {
        error!("network: there are {} cards", cards.len());
        return false;
    };
    let mut exchange = Exchange { card: card.clone(), sent: 0, received: 0 };
    let result = exchange.wait_for_link(true).and_then(|()| {
        announce(READY);
        script(&mut exchange)
    });
    if let Err(problem) = &result {
        error!("network: {problem}, with {:?}", exchange.card.counters());
    }
    result.is_ok()
}

fn announce(line: &str) {
    log::write_to_serial(Level::Test, format_args!("{line}"));
}

impl Exchange {
    fn send(&mut self, part: Part, number: u32) -> Result<(), String> {
        let mut frame = [0; LARGEST_FRAME];
        let length = build_frame(&mut frame, HOST, part, number);
        let start = time::now();
        loop {
            match self.card.send(&frame[..length]) {
                Ok(()) => break,
                Err(SendError::QueueFull) if time::now().duration_since(start) < TIME_LIMIT => {
                    task::yield_now();
                }
                Err(error) => return Err(format!("sending frame {number}: {error}")),
            }
        }
        self.sent += 1;
        Ok(())
    }

    fn receive(&mut self, buffer: &mut [u8; LARGEST_FRAME]) -> Result<usize, String> {
        let length = self.card.receive(buffer, TIME_LIMIT).ok_or("no frame came")?;
        self.received += 1;
        Ok(length)
    }

    fn is_expected(&self, frame: &[u8], part: Part, number: u32) -> bool {
        let mut expected = [0; LARGEST_FRAME];
        let length = build_frame(&mut expected, self.card.mac_address().0, part, number);
        expected[length..].fill(0);
        let has_right_length = frame.len() == length || length < 60 && frame.len() == 60;
        has_right_length && *frame == expected[..frame.len()]
    }

    fn expect(&mut self, part: Part, number: u32) -> Result<(), String> {
        let mut frame = [0; LARGEST_FRAME];
        let length = self.receive(&mut frame)?;
        if self.is_expected(&frame[..length], part, number) {
            Ok(())
        } else {
            let start = &frame[..length.min(20)];
            Err(format!("frame {number} arrived as {length} bytes that start with {start:x?}"))
        }
    }

    fn echo(&mut self, part: Part, count: u32) -> Result<(), String> {
        for number in 0..count {
            self.expect(part, number)?;
            self.send(part, number)?;
        }
        Ok(())
    }

    fn send_burst(&mut self, count: u32) -> Result<(), String> {
        (0..count).try_for_each(|number| self.send(Part::Burst, number))
    }

    /// Some cards fill up what is too short, so frames of zeros may come. All others must not.
    fn survive_malformed_frames(&mut self) -> Result<(), String> {
        announce(READY_FOR_MALFORMED);
        let mut frame = [0; LARGEST_FRAME];
        loop {
            let length = self.receive(&mut frame)?;
            let frame = &frame[..length];
            if self.is_expected(frame, Part::AfterMalformed, 0) {
                break;
            }
            if length > 60 || frame[6..].iter().any(|byte| *byte != 0) {
                return Err(format!("a malformed frame arrived with {length} bytes"));
            }
        }
        let malformed = self.card.counters().malformed;
        log::write_to_serial(Level::Test, format_args!("network: {malformed} malformed frames"));
        self.send(Part::AfterMalformed, 0)
    }

    /// Reads nothing until all frames have come. The first ones must have been kept.
    fn survive_flood(&mut self) -> Result<(), String> {
        let arrived = |card: &dyn NetworkDevice| {
            let counters = card.counters();
            counters.received + counters.dropped
        };
        let expected = arrived(&*self.card) + u64::from(FLOOD_COUNT);
        announce(READY_FOR_FLOOD);
        self.wait("the flood", |card| arrived(card) >= expected)?;
        (0..frame_queue::CAPACITY as u32).try_for_each(|number| self.expect(Part::Flood, number))
    }

    fn follow_link(&mut self) -> Result<(), String> {
        announce(WAITING_FOR_LINK_DOWN);
        self.wait_for_link(false)?;
        let answer = self.card.send(&[0; 60]);
        if answer != Err(SendError::LinkDown) {
            return Err(format!("sending without a link: {answer:?}"));
        }
        announce(WAITING_FOR_LINK_UP);
        self.wait_for_link(true)?;
        announce(LINK_IS_UP);
        Ok(())
    }

    fn wait_for_link(&self, is_up: bool) -> Result<(), String> {
        self.wait("the link", |card| (card.link_state() != LinkState::Down) == is_up)
    }

    fn wait(&self, what: &str, is_done: impl Fn(&dyn NetworkDevice) -> bool) -> Result<(), String> {
        let start = time::now();
        while !is_done(&*self.card) {
            if time::now().duration_since(start) > TIME_LIMIT {
                return Err(format!("{what} took too long"));
            }
            task::sleep(POLL_INTERVAL);
        }
        Ok(())
    }

    fn check_counters(&self, dropped: u64) -> Result<(), String> {
        let counters = self.card.counters();
        let (sent, received) = (self.sent, self.received);
        if (counters.sent, counters.received, counters.dropped) == (sent, received, dropped) {
            Ok(())
        } else {
            Err(format!("there were {sent} sent, {received} received, {dropped} dropped frames"))
        }
    }
}
