use super::rings::{Arrival, RING_SIZE, ReceiveRing, TransmitRing};
use crate::drivers::error::DriverError;
use crate::drivers::frame_queue::ReceivedFrames;
use crate::drivers::network::{
    LARGEST_FRAME, LinkState, MacAddress, NetworkCounters, NetworkDevice, SendError,
    check_frame_length, next_name,
};
use crate::drivers::pci::capability::PCI_EXPRESS;
use crate::drivers::pci::{InterruptKind, PciDevice};
use crate::drivers::registers::{MappedRegisters, Registers};
use crate::drivers::registry::register_network_device;
use crate::drivers::wait::wait_for;
use crate::interrupts::InterruptLine;
use crate::log::{self, Level};
use crate::sync::ThreadLock;
use crate::{info, task, warning};
use alloc::string::String;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use core::time::Duration;

const CONTROL: u64 = 0x0000;
const CONTROL_FULL_DUPLEX: u32 = 1 << 0;
const CONTROL_MASTER_DISABLE: u32 = 1 << 2;
const CONTROL_SET_LINK_UP: u32 = 1 << 6;
const CONTROL_RESET: u32 = 1 << 26;
const STATUS: u64 = 0x0008;
const STATUS_LINK_UP: u32 = 1 << 1;
const STATUS_SPEED_SHIFT: u32 = 6;
const STATUS_MASTER_ENABLED: u32 = 1 << 19;
const EEPROM_CONTROL: u64 = 0x0010;
const EEPROM_AUTO_READ_DONE: u32 = 1 << 9;
const EXTENDED_CONTROL: u64 = 0x0018;
/// Tells the management firmware that a driver has the card.
const EXTENDED_CONTROL_DRIVER_LOADED: u32 = 1 << 28;
/// Must be set for MSI-X, whose pending bits would otherwise stay set.
const EXTENDED_CONTROL_CLEAR_PENDING: u32 = 1 << 31;

const INTERRUPT_CAUSE: u64 = 0x00c0;
const INTERRUPT_THROTTLE: u64 = 0x00c4;
const INTERRUPT_MASK_SET: u64 = 0x00d0;
const INTERRUPT_MASK_CLEAR: u64 = 0x00d8;
/// Which message of MSI-X each cause raises.
const INTERRUPT_VECTORS: u64 = 0x00e4;
const FIRST_MESSAGE_THROTTLE: u64 = 0x00e8;
const CAUSE_LINK_CHANGED: u32 = 1 << 2;
const CAUSE_FEW_DESCRIPTORS: u32 = 1 << 4;
const CAUSE_OVERRUN: u32 = 1 << 6;
const CAUSE_RECEIVED: u32 = 1 << 7;
/// With MSI-X these two stand for the ones above.
const CAUSE_RECEIVE_QUEUE: u32 = 1 << 20;
const CAUSE_OTHER: u32 = 1 << 24;
const WANTED_CAUSES: u32 = CAUSE_LINK_CHANGED
    | CAUSE_FEW_DESCRIPTORS
    | CAUSE_OVERRUN
    | CAUSE_RECEIVED
    | CAUSE_RECEIVE_QUEUE
    | CAUSE_OTHER;
/// The valid bits for the receive queue and for other causes. All use message 0.
const VECTORS_ALL_ZERO: u32 = 1 << 3 | 1 << 19;
/// In units of 256 ns: at most about 20000 interrupts per second.
const THROTTLE_INTERVAL: u32 = 200;

const RECEIVE_CONTROL: u64 = 0x0100;
const RECEIVE_ENABLED: u32 = 1 << 1;
const RECEIVE_BROADCASTS: u32 = 1 << 15;
const RECEIVE_WITHOUT_CHECKSUM: u32 = 1 << 26;
const TRANSMIT_CONTROL: u64 = 0x0400;
const TRANSMIT_ENABLED: u32 = 1 << 1;
const TRANSMIT_PAD: u32 = 1 << 3;
/// How often a frame is tried in half duplex, and how late a collision can be there.
const TRANSMIT_COLLISIONS: u32 = 0x0f << 4 | 0x3f << 12;
const TRANSMIT_GAP: u64 = 0x0410;
/// The datasheet's values for copper: 8, 8 and 6.
const TRANSMIT_GAP_VALUE: u32 = 8 | 8 << 10 | 6 << 20;

const RECEIVE_RING: u64 = 0x2800;
const TRANSMIT_RING: u64 = 0x3800;
/// In both of them.
const RING_BYTE_LENGTH: u64 = 0x08;
const RING_HEAD: u64 = 0x10;
const RING_TAIL: u64 = 0x18;
const TRANSMIT_DESCRIPTOR_CONTROL: u64 = 0x3828;
/// The datasheet says that this bit must be set.
const TRANSMIT_COUNT_DESCRIPTORS: u32 = 1 << 22;

/// Frames that found no descriptor since the last read.
const MISSED_FRAMES: u64 = 0x4010;
const MULTICAST_TABLE: u64 = 0x5200;
const MULTICAST_TABLE_ENTRIES: u64 = 128;
const ADDRESS_LOW: u64 = 0x5400;
const ADDRESS_HIGH: u64 = 0x5404;
const ADDRESS_VALID: u32 = 1 << 31;
/// Past the last register that is used here.
const REGISTERS_SIZE: u64 = 0x6000;

/// In the PCI Express capability.
const LINK_CONTROL: u16 = 0x10;
const LINK_POWER_SAVING: u32 = 0b11;

const MASTER_DISABLE_TIME: Duration = Duration::from_millis(200);
const RESET_PAUSE: Duration = Duration::from_millis(1);
const RESET_TIME: Duration = Duration::from_millis(500);
const POLL_INTERVAL: Duration = Duration::from_millis(10);
/// How often the thread looks whether the card is still there.
const CHECK_INTERVAL: Duration = Duration::from_secs(1);
/// Lets other threads run if frames never stop.
const MOST_FRAMES_IN_A_ROW: usize = 256;

struct Card {
    name: String,
    mac_address: MacAddress,
    registers: MappedRegisters,
    transmit: ThreadLock<TransmitRing>,
    frames: ReceivedFrames,
    sent: AtomicU64,
    has_failed: AtomicBool,
}

pub fn attach(device: PciDevice) -> Result<(), DriverError> {
    device.enable_registers();
    // SAFETY: the driver gives the card only its rings and their buffers, which are never freed.
    let registers = unsafe { device.map_bar(0) }?;
    if !registers.contains(0, REGISTERS_SIZE) {
        return Err(DriverError::Invalid("the BAR is too small"));
    }
    turn_off_link_power_saving(&device);
    reset(&registers)?;
    let mac_address = read_mac_address(&registers)?;
    let line = InterruptLine::allocate().ok_or(DriverError::NoInterruptLine)?;
    let (transmit, receive) = (TransmitRing::allocate()?, ReceiveRing::allocate()?);
    let interrupts = device.enable_interrupts(line)?;
    // SAFETY: the card has been reset, and knows no addresses.
    unsafe { device.enable_dma() };
    start(&registers, &transmit, &receive, interrupts);
    let card = Arc::new(Card {
        name: next_name(),
        mac_address,
        registers,
        transmit: ThreadLock::new(transmit),
        frames: ReceivedFrames::default(),
        sent: AtomicU64::new(0),
        has_failed: AtomicBool::new(false),
    });
    // The link needs seconds after a reset, so it is usually still down here.
    info!("{}: Intel 82574L, {mac_address}, link {:?}", card.name, card.link_state());
    let device = Arc::new(device);
    let started = task::spawn("e1000e", {
        let (card, device) = (card.clone(), device.clone());
        move || card.run(receive, line, interrupts, &device)
    });
    if let Err(error) = started {
        card.stop(&device);
        return Err(error.into());
    }
    register_network_device(card);
    Ok(())
}

/// The specification update says that the card can hang if its link goes to one of the states that
/// save power.
fn turn_off_link_power_saving(device: &PciDevice) {
    let Some(start) = device.find_capability(PCI_EXPRESS, LINK_CONTROL + 4) else { return };
    // The upper half has status bits that a one clears.
    let control = device.read_config_u32(start + LINK_CONTROL) & 0xffff;
    // SAFETY: the register only decides about the states of the link.
    unsafe { device.write_config_u32(start + LINK_CONTROL, control & !LINK_POWER_SAVING) };
}

fn reset(registers: &MappedRegisters) -> Result<(), DriverError> {
    if registers.read_u32(STATUS) == u32::MAX {
        return Err(DriverError::Invalid("the registers don't answer"));
    }
    registers.write_u32(INTERRUPT_MASK_CLEAR, u32::MAX);
    registers.write_u32(RECEIVE_CONTROL, 0);
    registers.write_u32(TRANSMIT_CONTROL, 0);
    let control = registers.read_u32(CONTROL);
    registers.write_u32(CONTROL, control | CONTROL_MASTER_DISABLE);
    // The reset follows anyway. It is the only way out if requests never end.
    wait_for(MASTER_DISABLE_TIME, || registers.read_u32(STATUS) & STATUS_MASTER_ENABLED == 0);
    registers.write_u32(CONTROL, control | CONTROL_MASTER_DISABLE | CONTROL_RESET);
    // The card doesn't answer at first.
    task::sleep(RESET_PAUSE);
    let has_ended = || {
        registers.read_u32(CONTROL) & CONTROL_RESET == 0
            && registers.read_u32(EEPROM_CONTROL) & EEPROM_AUTO_READ_DONE != 0
    };
    if !wait_for(RESET_TIME, has_ended) {
        return Err(DriverError::TimedOut("the reset doesn't end"));
    }
    registers.write_u32(INTERRUPT_MASK_CLEAR, u32::MAX);
    registers.write_u32(INTERRUPT_CAUSE, u32::MAX);
    Ok(())
}

/// The card has loaded the address from its EEPROM.
fn read_mac_address(registers: &MappedRegisters) -> Result<MacAddress, DriverError> {
    let high = registers.read_u32(ADDRESS_HIGH);
    let [a, b, c, d] = registers.read_u32(ADDRESS_LOW).to_le_bytes();
    let [e, f, ..] = high.to_le_bytes();
    let address = MacAddress([a, b, c, d, e, f]);
    if high & ADDRESS_VALID != 0 && address.is_valid_for_card() {
        Ok(address)
    } else {
        Err(DriverError::Invalid("the card has no address"))
    }
}

fn start(
    registers: &MappedRegisters,
    transmit: &TransmitRing,
    receive: &ReceiveRing,
    interrupts: InterruptKind,
) {
    let mut extended = registers.read_u32(EXTENDED_CONTROL) | EXTENDED_CONTROL_DRIVER_LOADED;
    if interrupts == InterruptKind::MsiX {
        extended |= EXTENDED_CONTROL_CLEAR_PENDING;
        registers.write_u32(INTERRUPT_VECTORS, VECTORS_ALL_ZERO);
        registers.write_u32(FIRST_MESSAGE_THROTTLE, THROTTLE_INTERVAL);
    } else {
        registers.write_u32(INTERRUPT_THROTTLE, THROTTLE_INTERVAL);
    }
    registers.write_u32(EXTENDED_CONTROL, extended);
    for entry in 0..MULTICAST_TABLE_ENTRIES {
        registers.write_u32(MULTICAST_TABLE + 4 * entry, 0);
    }
    for (ring, address) in [(RECEIVE_RING, receive.address()), (TRANSMIT_RING, transmit.address())]
    {
        registers.write_u64(ring, address);
        registers.write_u32(ring + RING_BYTE_LENGTH, RING_SIZE as u32);
        registers.write_u32(ring + RING_HEAD, 0);
        registers.write_u32(ring + RING_TAIL, 0);
    }
    let descriptor_control = registers.read_u32(TRANSMIT_DESCRIPTOR_CONTROL);
    let descriptor_control = descriptor_control | TRANSMIT_COUNT_DESCRIPTORS;
    registers.write_u32(TRANSMIT_DESCRIPTOR_CONTROL, descriptor_control);
    registers.write_u32(TRANSMIT_GAP, TRANSMIT_GAP_VALUE);
    registers.write_u32(TRANSMIT_CONTROL, TRANSMIT_ENABLED | TRANSMIT_PAD | TRANSMIT_COLLISIONS);
    // Without the bit for long frames the card itself drops those above 1522 bytes. Buffers have 2048
    // bytes if the size field is zero.
    let receive_control = RECEIVE_ENABLED | RECEIVE_BROADCASTS | RECEIVE_WITHOUT_CHECKSUM;
    registers.write_u32(RECEIVE_CONTROL, receive_control);
    // Descriptors may be handed over only once receiving is on.
    registers.write_u32(RECEIVE_RING + RING_TAIL, ReceiveRing::FIRST_TAIL);
    let control = registers.read_u32(CONTROL) & !CONTROL_MASTER_DISABLE;
    registers.write_u32(CONTROL, control | CONTROL_SET_LINK_UP | CONTROL_FULL_DUPLEX);
    registers.write_u32(INTERRUPT_MASK_SET, WANTED_CAUSES);
}

impl Card {
    /// Moves frames from the ring to the queue. Returns when the card is gone.
    fn run(
        &self,
        mut ring: ReceiveRing,
        line: &InterruptLine,
        interrupts: InterruptKind,
        device: &PciDevice,
    ) {
        let timeout =
            if interrupts == InterruptKind::None { POLL_INTERVAL } else { CHECK_INTERVAL };
        let mut link_state = self.link_state();
        loop {
            // A cause raises an interrupt only while it is clear. The one that sets it again can come
            // while the ring is read, so it must count as well.
            let count = line.count();
            let causes = self.registers.read_u32(INTERRUPT_CAUSE);
            if causes == u32::MAX && self.registers.read_u32(STATUS) == u32::MAX {
                break;
            }
            self.registers.write_u32(INTERRUPT_CAUSE, causes);
            let new_state = self.link_state();
            if new_state != link_state {
                link_state = new_state;
                let name = &self.name;
                log::write_to_serial(Level::Info, format_args!("{name}: link {link_state:?}"));
            }
            self.take_arrivals(&mut ring);
            if ring.has_arrival() {
                task::yield_now();
                continue;
            }
            line.wait_until(timeout, || ring.has_arrival() || line.count() != count);
        }
        warning!("{}: the card is gone", self.name);
        self.stop(device);
    }

    fn take_arrivals(&self, ring: &mut ReceiveRing) {
        for _ in 0..MOST_FRAMES_IN_A_ROW {
            let Some(arrival) = ring.arrival() else { break };
            match arrival {
                Arrival::Frame { offset, length } => {
                    self.frames.accept(ring.buffers(), offset, length);
                }
                Arrival::Malformed => self.frames.reject(),
                Arrival::Part => {}
            }
            self.registers.write_u32(RECEIVE_RING + RING_TAIL, ring.give_back());
        }
    }

    /// The rings are never freed, so it doesn't matter whether the card obeys.
    fn stop(&self, device: &PciDevice) {
        self.has_failed.store(true, Ordering::Relaxed);
        self.registers.write_u32(INTERRUPT_MASK_CLEAR, u32::MAX);
        self.registers.write_u32(RECEIVE_CONTROL, 0);
        self.registers.write_u32(TRANSMIT_CONTROL, 0);
        device.disable_interrupts();
        device.stop_dma();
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
        let status = self.registers.read_u32(STATUS);
        if status == u32::MAX || status & STATUS_LINK_UP == 0 {
            return LinkState::Down;
        }
        LinkState::Up(Some(match status >> STATUS_SPEED_SHIFT & 0b11 {
            0 => 10,
            1 => 100,
            _ => 1000,
        }))
    }

    fn send(&self, frame: &[u8]) -> Result<(), SendError> {
        check_frame_length(frame)?;
        if self.has_failed.load(Ordering::Relaxed) {
            return Err(SendError::Unavailable);
        }
        if self.link_state() == LinkState::Down {
            return Err(SendError::LinkDown);
        }
        let mut ring = self.transmit.lock();
        let tail = ring.push(frame).ok_or(SendError::QueueFull)?;
        self.registers.write_u32(TRANSMIT_RING + RING_TAIL, tail);
        self.sent.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn receive(&self, buffer: &mut [u8; LARGEST_FRAME], timeout: Duration) -> Option<usize> {
        self.frames.receive(buffer, timeout)
    }

    fn counters(&self) -> NetworkCounters {
        let missed = self.registers.read_u32(MISSED_FRAMES);
        if missed != u32::MAX {
            self.frames.add_dropped(missed.into());
        }
        self.frames.counters(self.sent.load(Ordering::Relaxed))
    }
}
