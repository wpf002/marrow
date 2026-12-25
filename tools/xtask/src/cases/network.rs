//! Network cards. The guest test and the peer here run the same script from both sides.

use std::time::{Duration, Instant};

use super::{DEFAULT_MEMORY, Expectation, LARGE_MEMORY, TestCase, check_case};
use crate::evidence::Evidence;
use crate::guest::Guest;
use crate::network_peer::NetworkPeer;
use crate::rig::{BuildRig, Rig};

// These and the contents of frames are mirrored in `kernel/src/guest_tests/network.rs`.
const READY: &str = "[test] network: ready";
const READY_FOR_MALFORMED: &str = "[test] network: ready for malformed frames";
const READY_FOR_FLOOD: &str = "[test] network: ready for a flood";
const WAITING_FOR_LINK_DOWN: &str = "[test] network: waiting for the link to go down";
const WAITING_FOR_LINK_UP: &str = "[test] network: waiting for the link to come up";
const LINK_IS_UP: &str = "[test] network: the link is up";
const ECHO_COUNT: u32 = 8000;
const BURST_COUNT: u32 = 8000;
const FLOOD_COUNT: u32 = 2000;
const LAST_ECHO_COUNT: u32 = 1000;
const LOAD_COUNT: u32 = 5000;
const ETHERNET_TYPE: [u8; 2] = [0x88, 0xb5];
const LENGTHS: [usize; 8] = [14, 59, 60, 1514, 15, 1513, 61, 0];
const HOST: [u8; 6] = [0x06, 0, 0, 0, 0, 1];
const ECHO: u8 = 1;
const BURST: u8 = 2;
const AFTER_MALFORMED: u8 = 3;
const FLOOD: u8 = 4;
const LAST_ECHO: u8 = 5;

const SMALLEST_FRAME: usize = 60;
/// More than the ring of any driver, and no more than the kernel keeps for a slow reader.
const FRAMES_AT_ONCE: u32 = 250;

/// The drivers look for frames so often if there is no interrupt, which would hide a lost one.
const LOST_INTERRUPT_TIME: Duration = Duration::from_secs(1);

const GUEST: [u8; 6] = [0x52, 0x54, 0x00, 0xab, 0xcd, 0xef];
const GUEST_TEXT: &str = "52:54:00:ab:cd:ef";
const NETDEV_ID: &str = "cable";
const CARD_ID: &str = "card";

const PASSED: &str = "[info] test passed: network";
const UNDER_LOAD_PASSED: &str = "[info] test passed: network-under-load";

pub const ALL: &[TestCase] = &[
    case(
        "e1000e",
        "network",
        PASSED,
        |_| cable("e1000e", |peer, guest| run_all(peer, guest, 0)),
        |evidence| {
            // The card itself drops what is longer than a frame with a VLAN tag.
            check(evidence, "Intel 82574L", Some(3))
        },
    ),
    case(
        "e1000e-under-load",
        "network-under-load",
        UNDER_LOAD_PASSED,
        |_| cable("e1000e", run_under_load),
        |evidence| check(evidence, "Intel 82574L", None),
    ),
    case(
        "virtio-net",
        "network",
        PASSED,
        // QEMU's virtio card never takes another frame after an empty one, so there is none.
        |_| cable("virtio-net-pci", |peer, guest| run_all(peer, guest, 1)),
        // The runts, and what is too long but fits into a buffer.
        |evidence| check(evidence, "virtio", Some(19)),
    ),
    // Has only the modern interface, and queues of another size.
    case(
        "virtio-net-under-load",
        "network-under-load",
        UNDER_LOAD_PASSED,
        |_| cable("virtio-net-pci-non-transitional,rx_queue_size=1024", run_under_load),
        |evidence| check(evidence, "virtio", None),
    ),
    // Without MSI-X the driver has to look for frames itself.
    case(
        "virtio-net-without-interrupts",
        "network-under-load",
        UNDER_LOAD_PASSED,
        |_| cable("virtio-net-pci,vectors=0", run_under_load),
        |evidence| check(evidence, "virtio", None),
    ),
    high_buffers_case(
        "e1000e-6g",
        |_| cable("e1000e", run_under_load),
        |evidence| check(evidence, "Intel 82574L", None),
    ),
    high_buffers_case(
        "virtio-net-6g",
        |_| cable("virtio-net-pci", run_under_load),
        |evidence| check(evidence, "virtio", None),
    ),
];

/// The guest leaves no memory below 4 GiB to the driver.
const fn high_buffers_case(
    name: &'static str,
    rig: BuildRig,
    check: fn(&Evidence) -> Result<(), String>,
) -> TestCase {
    const PASSED: &str = "[info] test passed: network-under-load-high";
    TestCase { memory: LARGE_MEMORY, ..case(name, "network-under-load-high", PASSED, rig, check) }
}

const fn case(
    name: &'static str,
    guest_test: &'static str,
    passed: &'static str,
    rig: BuildRig,
    check: fn(&Evidence) -> Result<(), String>,
) -> TestCase {
    TestCase {
        rig: Some(rig),
        expectation: Expectation::Completion { line: passed, check },
        ..check_case(name, guest_test, passed, DEFAULT_MEMORY)
    }
}

type Script = fn(&mut NetworkPeer, &mut Guest) -> Result<(), String>;

struct Cable {
    card: &'static str,
    peer: NetworkPeer,
    script: Script,
}

fn cable(card: &'static str, script: Script) -> Result<Box<dyn Rig>, String> {
    Ok(Box::new(Cable { card, peer: NetworkPeer::new()?, script }))
}

impl Rig for Cable {
    fn arguments(&self) -> Result<Vec<String>, String> {
        let Self { card, peer, .. } = self;
        // Without its ROM the firmware has no driver that sends frames of its own.
        let card = format!("{card},id={CARD_ID},netdev={NETDEV_ID},mac={GUEST_TEXT},romfile=");
        Ok(vec!["-netdev".to_owned(), peer.netdev(NETDEV_ID), "-device".to_owned(), card])
    }

    fn exercise(&mut self, guest: &mut Guest) -> Result<(), String> {
        guest.wait_for_line(READY)?;
        (self.script)(&mut self.peer, guest)
    }
}

fn run_all(peer: &mut NetworkPeer, guest: &mut Guest, shortest_frame: usize) -> Result<(), String> {
    let start = Instant::now();
    exchange_echoes(peer, ECHO, ECHO_COUNT)?;
    let elapsed = start.elapsed();
    if elapsed > LOST_INTERRUPT_TIME * (ECHO_COUNT / FRAMES_AT_ONCE) / 2 {
        return Err(format!("the echoes took {elapsed:?}, as if interrupts were lost"));
    }
    expect_frames(peer, BURST, 0..BURST_COUNT)?;

    guest.wait_for_line(READY_FOR_MALFORMED)?;
    peer.send(&malformed_frames(shortest_frame))?;
    peer.send(&[build_frame(GUEST, AFTER_MALFORMED, 0)])?;
    expect_frames(peer, AFTER_MALFORMED, 0..1)?;

    guest.wait_for_line(READY_FOR_FLOOD)?;
    peer.send(&build_frames(FLOOD, 0..FLOOD_COUNT))?;

    guest.wait_for_line(WAITING_FOR_LINK_DOWN)?;
    guest.qmp()?.set_link(CARD_ID, false)?;
    guest.wait_for_line(WAITING_FOR_LINK_UP)?;
    guest.qmp()?.set_link(CARD_ID, true)?;
    guest.wait_for_line(LINK_IS_UP)?;
    exchange_echoes(peer, LAST_ECHO, LAST_ECHO_COUNT)
}

fn run_under_load(peer: &mut NetworkPeer, _guest: &mut Guest) -> Result<(), String> {
    exchange_echoes(peer, ECHO, LOAD_COUNT)?;
    expect_frames(peer, BURST, 0..LOAD_COUNT)
}

fn build_frames(part: u8, numbers: std::ops::Range<u32>) -> Vec<Vec<u8>> {
    numbers.map(|number| build_frame(GUEST, part, number)).collect()
}

fn build_frame(receiver: [u8; 6], part: u8, number: u32) -> Vec<u8> {
    const MULTIPLIER: u32 = 0x9e37_79b1;
    let length = match LENGTHS[number as usize % LENGTHS.len()] {
        0 => 14 + number as usize * 37 % 1501,
        length => length,
    };
    let mut frame: Vec<u8> = (0..length as u32)
        .map(|index| ((number ^ index).wrapping_mul(MULTIPLIER) >> 24) as u8)
        .collect();
    frame[..6].copy_from_slice(&receiver);
    frame[6..8].copy_from_slice(&[0x06, part]);
    frame[8..12].copy_from_slice(&number.to_be_bytes());
    frame[12..14].copy_from_slice(&ETHERNET_TYPE);
    frame
}

/// Too short for a header or too long for Ethernet, and all for the guest's address.
fn malformed_frames(shortest: usize) -> Vec<Vec<u8>> {
    const LONG: [usize; 10] = [1515, 1516, 1518, 1519, 1522, 1523, 2048, 2049, 9000, 65535];
    let short = (shortest..14).map(|length| GUEST.into_iter().chain([0; 8]).take(length).collect());
    let long = LONG.map(|length| {
        let mut frame = GUEST.to_vec();
        frame.resize(length, 0xee);
        frame
    });
    short.chain(long).collect()
}

fn exchange_echoes(peer: &mut NetworkPeer, part: u8, count: u32) -> Result<(), String> {
    for start in (0..count).step_by(FRAMES_AT_ONCE as usize) {
        let numbers = start..count.min(start + FRAMES_AT_ONCE);
        peer.send(&build_frames(part, numbers.clone()))?;
        expect_frames(peer, part, numbers)?;
    }
    Ok(())
}

/// The firmware may have sent frames before it started the kernel. They come before the first echo.
fn expect_frames(
    peer: &mut NetworkPeer,
    part: u8,
    numbers: std::ops::Range<u32>,
) -> Result<(), String> {
    for number in numbers {
        let mut frame = peer.receive()?;
        while (part, number) == (ECHO, 0) && !frame[12..].starts_with(&ETHERNET_TYPE) {
            frame = peer.receive()?;
        }
        let mut expected = build_frame(HOST, part, number);
        expected.resize(expected.len().max(SMALLEST_FRAME), 0);
        if frame != expected {
            let start = &frame[..frame.len().min(20)];
            return Err(format!(
                "instead of frame {number} of part {part} came {} bytes that start with {start:x?}",
                frame.len()
            ));
        }
    }
    Ok(())
}

fn check(evidence: &Evidence, card: &str, malformed: Option<u32>) -> Result<(), String> {
    let mut expected = vec![format!("[info] net0: {card}, {GUEST_TEXT}, link ")];
    if let Some(malformed) = malformed {
        expected.push(format!("[test] network: {malformed} malformed frames"));
    }
    for start in expected {
        if !evidence.serial.iter().any(|line| line.starts_with(&start)) {
            return Err(format!("no line starts with {start:?}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_have_all_important_lengths_and_differ() {
        let frames = build_frames(ECHO, 0..1000);
        for length in [14, 59, 60, 1514] {
            assert!(frames.iter().any(|frame| frame.len() == length));
        }
        assert!(frames.iter().all(|frame| (14..=1514).contains(&frame.len())));
        assert!(frames.windows(2).all(|pair| pair[0] != pair[1]));
    }
}
