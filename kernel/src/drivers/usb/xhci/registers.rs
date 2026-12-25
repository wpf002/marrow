//! Where the controller has its registers, and what their bits mean.

use crate::drivers::dma::AddressWidth;
use crate::drivers::registers::Registers;
use alloc::vec;
use alloc::vec::Vec;

const CAPABILITY_LENGTH: u64 = 0x00;
const STRUCTURAL_1: u64 = 0x04;
const STRUCTURAL_2: u64 = 0x08;
const CAPABILITIES_1: u64 = 0x10;
const DOORBELL_OFFSET: u64 = 0x14;
const RUNTIME_OFFSET: u64 = 0x18;
const CAPABILITY_REGISTERS_SIZE: u64 = 0x20;

const HAS_64_BIT_ADDRESSES: u32 = 1 << 0;
const HAS_LARGE_CONTEXTS: u32 = 1 << 2;
const HAS_PORT_POWER: u32 = 1 << 3;

pub const COMMAND: u64 = 0x00;
pub const COMMAND_RUN: u32 = 1 << 0;
pub const COMMAND_RESET: u32 = 1 << 1;
pub const COMMAND_INTERRUPTS: u32 = 1 << 2;

pub const STATUS: u64 = 0x04;
pub const STATUS_HALTED: u32 = 1 << 0;
pub const STATUS_MEMORY_ERROR: u32 = 1 << 2;
pub const STATUS_INTERRUPT: u32 = 1 << 3;
pub const STATUS_NOT_READY: u32 = 1 << 11;
pub const STATUS_INTERNAL_ERROR: u32 = 1 << 12;

pub const PAGE_SIZES: u64 = 0x08;
pub const PAGE_SIZE_4K: u32 = 1 << 0;
pub const COMMAND_RING: u64 = 0x18;
const COMMAND_RING_ABORT: u64 = 1 << 2;
const COMMAND_RING_RUNNING: u32 = 1 << 3;
pub const DEVICE_CONTEXTS: u64 = 0x30;
pub const CONFIGURE: u64 = 0x38;

const FIRST_PORT: u64 = 0x400;
const PORT_STRIDE: u64 = 0x10;

/// Relative to the interrupter, of which only the first is used.
pub const INTERRUPTER_MANAGEMENT: u64 = 0x00;
pub const INTERRUPTER_PENDING: u32 = 1 << 0;
pub const INTERRUPTER_ENABLED: u32 = 1 << 1;
pub const INTERRUPTER_MODERATION: u64 = 0x04;
pub const EVENT_TABLE_SIZE: u64 = 0x08;
pub const EVENT_TABLE: u64 = 0x10;
pub const EVENT_DEQUEUE: u64 = 0x18;
pub const EVENT_HANDLER_BUSY: u64 = 1 << 3;
const FIRST_INTERRUPTER: u64 = 0x20;
const INTERRUPTER_SIZE: u64 = 0x20;

const DOORBELL_SIZE: u64 = 4;
/// More devices than ports on any laptop. Limits the memory for a controller that claims more.
const MOST_SLOTS: u8 = 64;

/// Makes the controller give up the command under way, and then stop the ring. `next` is the position
/// of the next command. The controller ignores it while the ring runs, but takes it if the ring stops
/// between the two halves of this write.
pub fn abort_command(registers: &dyn Registers, layout: &Layout, next: u64) {
    if is_command_ring_running(registers, layout) {
        registers.write_u64(layout.operational(COMMAND_RING), next | COMMAND_RING_ABORT);
    }
}

pub fn is_command_ring_running(registers: &dyn Registers, layout: &Layout) -> bool {
    registers.read_u32(layout.operational(COMMAND_RING)) & COMMAND_RING_RUNNING != 0
}

/// What the capability registers say. All offsets are inside the registers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    operational: u64,
    interrupter: u64,
    doorbells: u64,
    first_extended_capability: Option<u64>,
    pub port_count: u8,
    pub slot_count: u8,
    pub scratchpad_count: usize,
    pub context_size: usize,
    pub address_width: AddressWidth,
    pub has_port_power: bool,
}

impl Layout {
    pub fn read(registers: &dyn Registers) -> Result<Self, &'static str> {
        if !registers.contains(0, CAPABILITY_REGISTERS_SIZE) {
            return Err("the BAR is too small");
        }
        let first = registers.read_u32(CAPABILITY_LENGTH);
        if first == u32::MAX {
            return Err("the registers don't answer");
        }
        let structural_1 = registers.read_u32(STRUCTURAL_1);
        let structural_2 = registers.read_u32(STRUCTURAL_2);
        let capabilities = registers.read_u32(CAPABILITIES_1);
        let extended = u64::from(capabilities >> 16) * 4;
        let layout = Self {
            operational: u64::from(first as u8),
            interrupter: u64::from(registers.read_u32(RUNTIME_OFFSET) & !0x1f) + FIRST_INTERRUPTER,
            doorbells: u64::from(registers.read_u32(DOORBELL_OFFSET) & !0b11),
            first_extended_capability: (extended != 0).then_some(extended),
            port_count: (structural_1 >> 24) as u8,
            slot_count: (structural_1 as u8).min(MOST_SLOTS),
            scratchpad_count: (structural_2 >> 21 & 0x1f) as usize * 32
                + (structural_2 >> 27) as usize,
            context_size: if capabilities & HAS_LARGE_CONTEXTS != 0 { 64 } else { 32 },
            address_width: if capabilities & HAS_64_BIT_ADDRESSES != 0 {
                AddressWidth::Bits64
            } else {
                AddressWidth::Bits32
            },
            has_port_power: capabilities & HAS_PORT_POWER != 0,
        };
        layout.check(registers).map(|()| layout)
    }

    fn check(&self, registers: &dyn Registers) -> Result<(), &'static str> {
        if self.port_count == 0 || self.slot_count == 0 {
            return Err("there are no ports or no device slots");
        }
        let ports_size = u64::from(self.port_count) * PORT_STRIDE;
        let doorbells_size = (u64::from(self.slot_count) + 1) * DOORBELL_SIZE;
        let is_inside = self.operational >= CAPABILITY_REGISTERS_SIZE
            && self.operational.is_multiple_of(4)
            && registers.contains(self.operational, FIRST_PORT + ports_size)
            && registers.contains(self.interrupter, INTERRUPTER_SIZE)
            && registers.contains(self.doorbells, doorbells_size);
        if is_inside { Ok(()) } else { Err("registers are outside the BAR") }
    }

    pub fn operational(&self, register: u64) -> u64 {
        self.operational + register
    }

    pub fn interrupter(&self, register: u64) -> u64 {
        self.interrupter + register
    }

    /// Slot 0 is the command ring's.
    pub fn doorbell(&self, slot: u8) -> u64 {
        assert!(slot <= self.slot_count, "there is no slot {slot}");
        self.doorbells + u64::from(slot) * DOORBELL_SIZE
    }

    /// The status and control register of a port, counted from 1 as everywhere in xHCI.
    pub fn port(&self, port: u8) -> u64 {
        assert!((1..=self.port_count).contains(&port), "there is no port {port}");
        self.operational + FIRST_PORT + u64::from(port - 1) * PORT_STRIDE
    }

    /// The ids and places of all extended capabilities, up to a limit.
    fn extended_capabilities(&self, registers: &dyn Registers) -> Vec<(u8, u64)> {
        const MOST_CAPABILITIES: usize = 256;
        let mut found = Vec::new();
        let mut next = self.first_extended_capability;
        while let Some(offset) = next.filter(|offset| registers.contains(*offset, 4)) {
            let header = registers.read_u32(offset);
            if header == u32::MAX || found.len() == MOST_CAPABILITIES {
                break;
            }
            found.push((header as u8, offset));
            let distance = u64::from(header >> 8 & 0xff) * 4;
            next = (distance != 0).then_some(offset + distance);
        }
        found
    }

    /// Where the firmware says whether it still uses the controller.
    pub fn firmware_handoff(&self, registers: &dyn Registers) -> Option<u64> {
        const LEGACY_SUPPORT: u8 = 1;
        self.extended_capabilities(registers)
            .into_iter()
            .find(|(id, offset)| *id == LEGACY_SUPPORT && registers.contains(*offset, 8))
            .map(|(_, offset)| offset)
    }

    /// What each port speaks. Port 1 comes first. `None` for those that no protocol claims.
    pub fn port_protocols(&self, registers: &dyn Registers) -> Vec<Option<PortProtocol>> {
        const SUPPORTED_PROTOCOL: u8 = 2;
        const NAME: u32 = u32::from_le_bytes(*b"USB ");
        let mut protocols = vec![None; self.port_count.into()];
        for (id, offset) in self.extended_capabilities(registers) {
            if id != SUPPORTED_PROTOCOL
                || !registers.contains(offset, 16)
                || registers.read_u32(offset + 4) != NAME
            {
                continue;
            }
            let major = (registers.read_u32(offset) >> 24) as u8;
            let [first, count, ..] = registers.read_u32(offset + 8).to_le_bytes();
            let slot_type = (registers.read_u32(offset + 12) & 0x1f) as u8;
            let protocol = PortProtocol { is_usb_3: major >= 3, slot_type };
            let ports = usize::from(first).saturating_sub(1)..;
            for port in ports.take(if first == 0 { 0 } else { count.into() }) {
                if let Some(entry) = protocols.get_mut(port) {
                    *entry = Some(protocol);
                }
            }
        }
        protocols
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PortProtocol {
    pub is_usb_3: bool,
    /// What the command that enables a slot needs for devices at the port.
    pub slot_type: u8,
}

/// The value of a port's status and control register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PortStatus(pub u32);

impl PortStatus {
    const CONNECTED: u32 = 1 << 0;
    const ENABLED: u32 = 1 << 1;
    const OVER_CURRENT: u32 = 1 << 3;
    const RESET: u32 = 1 << 4;
    const POWER: u32 = 1 << 9;
    const CONNECTION_CHANGED: u32 = 1 << 17;
    const WARM_RESET_ENDED: u32 = 1 << 19;
    const RESET_ENDED: u32 = 1 << 21;
    const WARM_RESET: u32 = 1 << 31;
    /// All of them are cleared by writing one.
    const CHANGES: u32 = 0x7f << 17;
    /// Power, indicator and wake settings. Everything else either ignores writes or acts when a one
    /// is written, also the bit that says that the port is enabled.
    const KEPT: u32 = Self::POWER | 0b11 << 14 | 0b111 << 25;

    pub fn is_connected(self) -> bool {
        self.0 & Self::CONNECTED != 0
    }

    pub fn is_enabled(self) -> bool {
        self.0 & Self::ENABLED != 0
    }

    pub fn is_powered(self) -> bool {
        self.0 & Self::POWER != 0
    }

    pub fn has_over_current(self) -> bool {
        self.0 & Self::OVER_CURRENT != 0
    }

    pub fn has_connection_changed(self) -> bool {
        self.0 & Self::CONNECTION_CHANGED != 0
    }

    pub fn has_reset_ended(self) -> bool {
        self.0 & Self::RESET == 0 && self.0 & (Self::RESET_ENDED | Self::WARM_RESET_ENDED) != 0
    }

    /// The link of a USB 3 port is up.
    pub fn is_link_active(self) -> bool {
        self.link_state() == 0
    }

    /// The link of a USB 3 port is in a state that only a warm reset ends: inactive or compliance.
    pub fn has_link_failed(self) -> bool {
        matches!(self.link_state(), 6 | 10)
    }

    fn link_state(self) -> u32 {
        self.0 >> 5 & 0xf
    }

    pub fn speed(self) -> Option<Speed> {
        let id = (self.0 >> 10 & 0xf) as u8;
        match id {
            0 => None,
            1 => Some(Speed::Full),
            2 => Some(Speed::Low),
            3 => Some(Speed::High),
            _ => Some(Speed::Super(id)),
        }
    }

    /// What to write to clear the changes that this value shows.
    pub fn acknowledgement(self) -> u32 {
        self.0 & (Self::KEPT | Self::CHANGES)
    }

    pub fn with_reset(self) -> u32 {
        self.0 & Self::KEPT | Self::RESET
    }

    pub fn with_warm_reset(self) -> u32 {
        self.0 & Self::KEPT | Self::WARM_RESET
    }

    pub fn with_power(self) -> u32 {
        self.0 & Self::KEPT | Self::POWER
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    Low,
    Full,
    High,
    /// With the id that the controller has for it.
    Super(u8),
}

impl Speed {
    /// As the slot context has it.
    pub fn id(self) -> u8 {
        match self {
            Self::Full => 1,
            Self::Low => 2,
            Self::High => 3,
            Self::Super(id) => id,
        }
    }

    /// The packet size of the control endpoint until the device has told its own.
    pub fn first_control_packet(self) -> u16 {
        match self {
            Self::Low | Self::Full => 8,
            Self::High => 64,
            Self::Super(_) => 512,
        }
    }

    /// The packet size that the field in the device descriptor stands for, if it's allowed.
    pub fn control_packet(self, field: u8) -> Option<u16> {
        match (self, field) {
            (Self::Low, 8) | (Self::Full, 8 | 16 | 32 | 64) | (Self::High, 64) => {
                Some(field.into())
            }
            (Self::Super(_), 9) => Some(512),
            _ => None,
        }
    }

    /// The exponent of the interval in units of 125 us, from what an interrupt endpoint asks for.
    /// Never longer than that.
    pub fn interval_exponent(self, interval: u8) -> u8 {
        const LONGEST: u8 = 15;
        match self {
            Self::Low | Self::Full => (u32::from(interval.max(1)) * 8).ilog2() as u8,
            Self::High | Self::Super(_) => interval.saturating_sub(1).min(LONGEST),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::registers::fake::FakeRegisters;

    fn controller() -> FakeRegisters {
        let registers = FakeRegisters::new(0x4000);
        registers.write_u32(CAPABILITY_LENGTH, 0x0110_0040);
        registers.write_u32(STRUCTURAL_1, 8 << 24 | 1 << 8 | 200);
        registers.write_u32(STRUCTURAL_2, 1 << 21 | 2 << 27);
        registers.write_u32(CAPABILITIES_1, 0x200 << 16 | HAS_LARGE_CONTEXTS);
        registers.write_u32(DOORBELL_OFFSET, 0x2003);
        registers.write_u32(RUNTIME_OFFSET, 0x1000);
        registers
    }

    #[test]
    fn the_layout_is_read_and_bounded() {
        let layout = Layout::read(&controller()).unwrap();
        assert_eq!((layout.port_count, layout.slot_count, layout.scratchpad_count), (8, 64, 34));
        assert_eq!((layout.context_size, layout.address_width), (64, AddressWidth::Bits32));
        assert_eq!((layout.operational(4), layout.port(8)), (0x44, 0x4b0));
        assert_eq!((layout.interrupter(8), layout.doorbell(1)), (0x1028, 0x2004));
    }

    #[test]
    fn only_a_running_command_ring_is_aborted_and_never_loses_its_place() {
        const NEXT: u64 = 0x12_3456_7041;
        let registers = controller();
        let layout = Layout::read(&registers).unwrap();
        let ring = layout.operational(COMMAND_RING);
        abort_command(&registers, &layout, NEXT);
        assert_eq!(registers.read_u64(ring), 0);
        registers.write_u32(ring, COMMAND_RING_RUNNING);
        assert!(is_command_ring_running(&registers, &layout));
        abort_command(&registers, &layout, NEXT);
        assert_eq!(registers.read_u64(ring), 0x12_3456_7045);
    }

    #[test]
    fn registers_outside_the_bar_are_refused() {
        for (offset, value) in [
            (CAPABILITY_LENGTH, 0),
            (CAPABILITY_LENGTH, 0x41),
            (CAPABILITY_LENGTH, u32::MAX),
            (STRUCTURAL_1, 1),
            (STRUCTURAL_1, 8 << 24),
            (DOORBELL_OFFSET, 0x3ffc),
            (DOORBELL_OFFSET, u32::MAX),
            (RUNTIME_OFFSET, 0x3fe0),
        ] {
            let registers = controller();
            registers.write_u32(offset, value);
            assert!(Layout::read(&registers).is_err(), "{value:#x} at {offset:#x}");
        }
        assert!(Layout::read(&FakeRegisters::new(0x10)).is_err());
    }

    #[test]
    fn protocols_are_given_to_the_ports_that_exist() {
        let registers = controller();
        let write = |offset: u64, words: [u32; 4]| {
            for (index, word) in (0..).zip(words) {
                registers.write_u32(offset + 4 * index, word);
            }
        };
        write(0x800, [4 << 8 | 1, 0, 0, 0]);
        write(0x810, [0x0200_0000 | 4 << 8 | 2, 0x2042_5355, 0x0301, 0]);
        write(0x820, [0x0300_0000 | 4 << 8 | 2, 0x2042_5355, 0xff06, 5]);
        write(0x830, [0x0300_0000 | 2, 0x2042_5355, 0xff00, 1]);
        let layout = Layout::read(&registers).unwrap();
        assert_eq!(layout.firmware_handoff(&registers), Some(0x800));
        let usb_2 = Some(PortProtocol { is_usb_3: false, slot_type: 0 });
        let usb_3 = Some(PortProtocol { is_usb_3: true, slot_type: 5 });
        let expected = [usb_2, usb_2, usb_2, None, None, usb_3, usb_3, usb_3];
        assert_eq!(layout.port_protocols(&registers), expected);
    }

    #[test]
    fn a_list_of_capabilities_always_ends() {
        let registers = controller();
        for offset in (0x800..0x4000).step_by(4) {
            registers.write_u32(offset, 1 << 8 | 9);
        }
        let layout = Layout::read(&registers).unwrap();
        assert_eq!(layout.firmware_handoff(&registers), None);
        registers.write_u32(0x800, 0xff << 8 | 9);
        registers.write_u32(CAPABILITIES_1, 0xffff << 16);
        assert_eq!(Layout::read(&registers).unwrap().firmware_handoff(&registers), None);
    }

    #[test]
    fn writes_to_a_port_never_disable_it() {
        let all = PortStatus(u32::MAX);
        for value in
            [all.acknowledgement(), all.with_reset(), all.with_warm_reset(), all.with_power()]
        {
            assert_eq!(value & PortStatus::ENABLED, 0);
            assert_ne!(value & PortStatus::POWER, 0);
        }
        assert_eq!(all.with_reset() & PortStatus::CHANGES, 0);
        assert_eq!(all.acknowledgement() & (PortStatus::RESET | PortStatus::WARM_RESET), 0);
        assert_eq!(PortStatus(1 << 17 | 0x203).acknowledgement(), 1 << 17 | 0x200);
    }

    #[test]
    fn intervals_are_converted_and_never_get_longer() {
        for (interval, exponent) in [(0, 3), (1, 3), (8, 6), (10, 6), (16, 7), (255, 10)] {
            assert_eq!(Speed::Low.interval_exponent(interval), exponent, "{interval}");
        }
        for (interval, exponent) in [(0, 0), (1, 0), (4, 3), (16, 15), (255, 15)] {
            assert_eq!(Speed::High.interval_exponent(interval), exponent, "{interval}");
        }
    }

    #[test]
    fn control_packet_sizes_depend_on_the_speed() {
        assert_eq!(Speed::Full.control_packet(64), Some(64));
        assert_eq!(Speed::Full.control_packet(0), None);
        assert_eq!(Speed::Low.control_packet(64), None);
        assert_eq!(Speed::Super(4).control_packet(9), Some(512));
        assert_eq!(PortStatus(4 << 10).speed(), Some(Speed::Super(4)));
        assert_eq!(PortStatus(0).speed(), None);
    }
}
