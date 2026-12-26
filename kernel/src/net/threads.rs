//! The two threads that serve the card, the timers and the loopback.

use super::{change, change_as_sender, look, now};
use crate::arch::read_time_stamp_counter;
use crate::drivers::network::{LinkState, NetworkDevice, SendError};
use crate::info;
use crate::sync::SpinLock;
use crate::task::{self, SpawnError, WaitQueue};
use crate::time::TICKS_PER_SECOND;
use abi::{NetworkMode, RawNetworkConfiguration};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use core::time::Duration;
use netstack::LARGEST_FRAME;

type Card = Arc<dyn NetworkDevice>;

const LINK_CHECK_INTERVAL: Duration = Duration::from_secs(1);
/// How long a frame waits that the card had no room for.
const TICK: Duration = Duration::from_nanos(1_000_000_000 / TICKS_PER_SECOND);
/// The arrival of each of the first frames goes into the random numbers, and then of one in so many.
const FRAMES_THAT_STIR: u64 = 64;
const STIR_INTERVAL: u64 = 256;

static SENDER: WaitQueue = WaitQueue::new();
/// When the sender looks at the stack next. Zero if it has to do so at once.
static NEXT_LOOK: SpinLock<Duration> = SpinLock::new(Duration::ZERO);

pub fn start(card: Option<Card>) -> Result<(), SpawnError> {
    if let Some(card) = card.clone() {
        task::spawn("network receiver", move || receive(&*card))?;
    }
    task::spawn("network sender", move || Sender::new(card).run()).map(drop)
}

/// Wakes the sender if it would look at the stack later than that.
pub fn expect_work_at(deadline: Option<Duration>) {
    if deadline.is_some_and(|deadline| deadline < *NEXT_LOOK.lock()) {
        wake_sender();
    }
}

pub fn wake_sender() {
    *NEXT_LOOK.lock() = Duration::ZERO;
    SENDER.wake_all();
}

fn receive(card: &dyn NetworkDevice) {
    let mut frame = Box::new([0; LARGEST_FRAME]);
    let mut count = 0_u64;
    loop {
        let Some(length) = card.receive(&mut frame, Duration::MAX) else { continue };
        let stirs = count < FRAMES_THAT_STIR || count.is_multiple_of(STIR_INTERVAL);
        count = count.wrapping_add(1);
        change(|stack, now| {
            if stirs {
                stack.stir(&read_time_stamp_counter().to_le_bytes());
            }
            stack.receive_frame(&frame[..length], now);
        });
    }
}

struct Sender {
    card: Option<Card>,
    frame: Box<[u8; LARGEST_FRAME]>,
    /// The length of a frame that the card has no room for yet.
    waiting: Option<usize>,
    is_link_up: bool,
    next_link_check: Duration,
    /// What the last line in the log said.
    reported: RawNetworkConfiguration,
}

impl Sender {
    fn new(card: Option<Card>) -> Self {
        Self {
            card,
            frame: Box::new([0; LARGEST_FRAME]),
            waiting: None,
            is_link_up: false,
            next_link_check: Duration::ZERO,
            reported: RawNetworkConfiguration::default(),
        }
    }

    fn run(mut self) {
        loop {
            // Whatever changes from here on wakes the sender again.
            *NEXT_LOOK.lock() = Duration::MAX;
            self.check_link();
            let has_sent = self.send_next();
            let (has_delivered, _) = change_as_sender(|stack, now| stack.deliver_loopback(now));
            if !has_sent && !has_delivered {
                self.report_address();
                self.sleep();
            }
        }
    }

    fn check_link(&mut self) {
        let Some(card) = &self.card else { return };
        let now = now();
        if now < self.next_link_check {
            return;
        }
        self.next_link_check = now + LINK_CHECK_INTERVAL;
        let is_up = matches!(card.link_state(), LinkState::Up(_));
        if is_up != self.is_link_up {
            self.is_link_up = is_up;
            change_as_sender(|stack, now| stack.set_link(is_up, now));
        }
    }

    /// Returns whether another frame may follow at once.
    fn send_next(&mut self) -> bool {
        let Some(card) = &self.card else { return false };
        let frame = &mut self.frame;
        let next = self
            .waiting
            .take()
            .or_else(|| change_as_sender(|stack, now| stack.next_frame(now, frame)).0);
        let Some(length) = next else { return false };
        match card.send(&frame[..length]) {
            Ok(()) => true,
            Err(SendError::QueueFull) => {
                self.waiting = Some(length);
                false
            }
            Err(SendError::LinkDown | SendError::Unavailable) => {
                // The frame is lost, as on a cable that is pulled out.
                self.next_link_check = Duration::ZERO;
                self.is_link_up
            }
            Err(SendError::FrameLength(_)) => true,
        }
    }

    fn sleep(&self) {
        let start = now();
        let deadline = look(|stack| stack.next_deadline(start));
        let link_check = self.card.is_some().then_some(self.next_link_check);
        let retry = self.waiting.is_some().then_some(start + TICK);
        // Work for the card would come up at once while the card has no room.
        let deadline = deadline.filter(|deadline| retry.is_none() || *deadline > start);
        let until = [deadline, link_check, retry].into_iter().flatten().min();
        let until = until.unwrap_or(Duration::MAX);
        {
            let mut next_look = NEXT_LOOK.lock();
            if next_look.is_zero() {
                return;
            }
            *next_look = until;
        }
        let timeout = until.saturating_sub(start);
        SENDER.wait_until_timeout(timeout, || NEXT_LOOK.lock().is_zero());
    }

    fn report_address(&mut self) {
        let Some(card) = &self.card else { return };
        let configuration = look(|stack| stack.status(now())).configuration;
        let name = card.name();
        if configuration.address != self.reported.address
            || configuration.gateway != self.reported.gateway
            || configuration.prefix_length != self.reported.prefix_length
        {
            if configuration.address == [0; 4] {
                info!("{name}: no address any more");
            } else {
                info!("{name}: {}", describe(&configuration));
            }
        }
        self.reported = configuration;
    }
}

fn describe(configuration: &RawNetworkConfiguration) -> String {
    let RawNetworkConfiguration { mode, prefix_length, address, gateway, .. } = configuration;
    let [a, b, c, d] = address;
    let mut text = alloc::format!("{a}.{b}.{c}.{d}/{prefix_length}");
    if *gateway != [0; 4] {
        let [a, b, c, d] = gateway;
        text += &alloc::format!(", gateway {a}.{b}.{c}.{d}");
    }
    let is_from_dhcp = NetworkMode::from_number(*mode) == Some(NetworkMode::Dhcp);
    text + if is_from_dhcp { ", from DHCP" } else { ", set by hand" }
}
