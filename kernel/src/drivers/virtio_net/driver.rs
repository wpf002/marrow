use super::layout::{FEATURE_LINK_STATUS, choose_features};
use super::queue::{BUFFER_SIZE, BrokenQueue, Queue};
use super::transport::{Doorbell, Transport};
use crate::drivers::error::DriverError;
use crate::drivers::frame_queue::ReceivedFrames;
use crate::drivers::network::{
    LARGEST_FRAME, LinkState, MacAddress, NetworkCounters, NetworkDevice, SMALLEST_FRAME_ON_WIRE,
    SendError, check_frame_length, next_name,
};
use crate::drivers::pci::{InterruptKind, PciDevice};
use crate::drivers::registry::register_network_device;
use crate::interrupts::InterruptLine;
use crate::log::{self, Level};
use crate::sync::ThreadLock;
use crate::{info, task, warning};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use core::time::Duration;

const RECEIVE_QUEUE: u16 = 0;
const TRANSMIT_QUEUE: u16 = 1;

/// In front of each frame. All zeros when sending, because no offload is used. For the same reason
/// it says nothing of interest about received frames.
const HEADER_SIZE: usize = 12;

const MAC_ADDRESS: u64 = 0;
const LINK_STATUS: u64 = 6;
const LINK_UP: u16 = 1 << 0;
const CONFIGURATION_SIZE: u32 = 8;

const POLL_INTERVAL: Duration = Duration::from_millis(10);
/// How often the thread looks whether the card still works.
const CHECK_INTERVAL: Duration = Duration::from_secs(1);
/// Lets other threads run if frames never stop.
const MOST_FRAMES_IN_A_ROW: usize = 256;

struct Transmitter {
    queue: Queue,
    doorbell: Doorbell,
    free_buffers: Vec<u16>,
}

struct Receiver {
    queue: Queue,
    doorbell: Doorbell,
}

struct Card {
    name: String,
    mac_address: MacAddress,
    has_link_status: bool,
    transport: Transport,
    transmitter: ThreadLock<Transmitter>,
    frames: ReceivedFrames,
    sent: AtomicU64,
    has_failed: AtomicBool,
}

pub fn attach(device: PciDevice) -> Result<(), DriverError> {
    device.enable_registers();
    let transport = Transport::find(&device, CONFIGURATION_SIZE)?;
    let features = transport.negotiate(choose_features)?;
    let mac_address = transport
        .read_configuration(MAC_ADDRESS)
        .map(MacAddress)
        .filter(|address| address.is_valid_for_card())
        .ok_or(DriverError::Invalid("the card has no address"))?;
    let line = InterruptLine::allocate().ok_or(DriverError::NoInterruptLine)?;
    let (queue, doorbell) = transport.add_queue(RECEIVE_QUEUE, true)?;
    let mut receiver = Receiver { queue, doorbell };
    let (queue, doorbell) = transport.add_queue(TRANSMIT_QUEUE, false)?;
    let mut transmitter =
        Transmitter { free_buffers: (0..queue.size()).collect(), queue, doorbell };
    // Buffers of sent frames are taken back when the next one is sent.
    transmitter.queue.set_interrupts(false);
    for buffer in 0..receiver.queue.size() {
        receiver.queue.push(buffer, BUFFER_SIZE);
    }
    // Without a message for each entry the device would use an interrupt pin.
    let has_interrupts = device.enable_interrupts(line)? == InterruptKind::MsiX
        && transport.use_message(RECEIVE_QUEUE);
    // SAFETY: the device has been reset, and knows only the queues.
    unsafe { device.enable_dma() };
    transport.start(&[RECEIVE_QUEUE, TRANSMIT_QUEUE]);
    transport.ring(&receiver.doorbell);
    let card = Arc::new(Card {
        name: next_name(),
        mac_address,
        has_link_status: features & FEATURE_LINK_STATUS != 0,
        transport,
        transmitter: ThreadLock::new(transmitter),
        frames: ReceivedFrames::default(),
        sent: AtomicU64::new(0),
        has_failed: AtomicBool::new(false),
    });
    info!("{}: virtio, {mac_address}, link {:?}", card.name, card.link_state());
    let device = Arc::new(device);
    let started = task::spawn("virtio-net", {
        let (card, device) = (card.clone(), device.clone());
        move || card.run(receiver, line, has_interrupts, &device)
    });
    if let Err(error) = started {
        card.stop(&device);
        return Err(error.into());
    }
    register_network_device(card);
    Ok(())
}

impl Card {
    /// Moves frames from the device's queue to that of the readers. Returns when the card has
    /// failed.
    fn run(
        &self,
        mut receiver: Receiver,
        line: &InterruptLine,
        has_interrupts: bool,
        device: &PciDevice,
    ) {
        let timeout = if has_interrupts { CHECK_INTERVAL } else { POLL_INTERVAL };
        let mut link_state = self.link_state();
        while self.transport.is_running() && !self.has_failed.load(Ordering::Relaxed) {
            // Before the link state is read, so that a later change ends the wait.
            let count = line.count();
            let new_state = self.link_state();
            if new_state != link_state {
                link_state = new_state;
                let name = &self.name;
                log::write_to_serial(Level::Info, format_args!("{name}: link {link_state:?}"));
            }
            receiver.queue.set_interrupts(false);
            if self.take_arrivals(&mut receiver).is_err() {
                break;
            }
            receiver.queue.set_interrupts(true);
            if receiver.queue.has_used() {
                task::yield_now();
                continue;
            }
            line.wait_until(timeout, || receiver.queue.has_used() || line.count() != count);
        }
        warning!("{}: the card has failed", self.name);
        self.stop(device);
    }

    fn take_arrivals(&self, receiver: &mut Receiver) -> Result<(), BrokenQueue> {
        let queue = &mut receiver.queue;
        let mut has_pushed = false;
        for _ in 0..MOST_FRAMES_IN_A_ROW {
            let Some(used) = queue.pop()? else { break };
            match (used.length as usize).checked_sub(HEADER_SIZE) {
                Some(length) => {
                    let start = usize::from(used.buffer) * BUFFER_SIZE + HEADER_SIZE;
                    self.frames.accept(&queue.buffers, start, length);
                }
                None => self.frames.reject(),
            }
            queue.push(used.buffer, BUFFER_SIZE);
            has_pushed = true;
        }
        if has_pushed && queue.wants_notification() {
            self.transport.ring(&receiver.doorbell);
        }
        Ok(())
    }

    /// The queues are never freed, so it doesn't matter whether the device obeys.
    fn stop(&self, device: &PciDevice) {
        self.has_failed.store(true, Ordering::Relaxed);
        self.transport.reset();
        device.disable_interrupts();
        device.stop_dma();
    }
}

impl Transmitter {
    /// Returns false if the device still has all buffers.
    fn push(&mut self, frame: &[u8]) -> Result<bool, BrokenQueue> {
        while let Some(used) = self.queue.pop()? {
            self.free_buffers.push(used.buffer);
        }
        let Some(buffer) = self.free_buffers.pop() else { return Ok(false) };
        let start = usize::from(buffer) * BUFFER_SIZE;
        let length = HEADER_SIZE + frame.len().max(SMALLEST_FRAME_ON_WIRE);
        let end_of_frame = HEADER_SIZE + frame.len();
        let buffers = &mut self.queue.buffers;
        buffers.clear(start, HEADER_SIZE);
        buffers.copy_from(start + HEADER_SIZE, frame);
        buffers.clear(start + end_of_frame, length - end_of_frame);
        self.queue.push(buffer, length);
        Ok(true)
    }
}

impl NetworkDevice for Card {
    fn name(&self) -> &str {
        &self.name
    }

    fn mac_address(&self) -> MacAddress {
        self.mac_address
    }

    fn link_state(&self) -> LinkState {
        let is_up = !self.has_link_status
            || self.transport.read_configuration_u16(LINK_STATUS) & LINK_UP != 0;
        if is_up { LinkState::Up(None) } else { LinkState::Down }
    }

    fn send(&self, frame: &[u8]) -> Result<(), SendError> {
        check_frame_length(frame)?;
        if self.has_failed.load(Ordering::Relaxed) {
            return Err(SendError::Unavailable);
        }
        if self.link_state() == LinkState::Down {
            return Err(SendError::LinkDown);
        }
        let mut transmitter = self.transmitter.lock();
        match transmitter.push(frame) {
            Ok(true) => {}
            Ok(false) => return Err(SendError::QueueFull),
            Err(BrokenQueue) => {
                // The card's thread notices, and stops the card.
                self.has_failed.store(true, Ordering::Relaxed);
                return Err(SendError::Unavailable);
            }
        }
        if transmitter.queue.wants_notification() {
            self.transport.ring(&transmitter.doorbell);
        }
        self.sent.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn receive(&self, buffer: &mut [u8; LARGEST_FRAME], timeout: Duration) -> Option<usize> {
        self.frames.receive(buffer, timeout)
    }

    fn counters(&self) -> NetworkCounters {
        self.frames.counters(self.sent.load(Ordering::Relaxed))
    }
}
