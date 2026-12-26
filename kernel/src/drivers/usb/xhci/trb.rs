//! Transfer request blocks: what the kernel asks of the controller, and what the controller says.

pub const TRB_SIZE: usize = 16;

/// In the last word of every block. Its value says whose turn the block is.
pub const CYCLE: u32 = 1 << 0;
const TYPE_SHIFT: u32 = 10;
const TYPE_MASK: u32 = 0x3f;
const ENDPOINT_SHIFT: u32 = 16;
const SLOT_SHIFT: u32 = 24;

const NORMAL: u32 = 1;
const SETUP: u32 = 2;
const DATA: u32 = 3;
const STATUS: u32 = 4;
const LINK: u32 = 6;
const ENABLE_SLOT: u32 = 9;
const DISABLE_SLOT: u32 = 10;
const ADDRESS_DEVICE: u32 = 11;
const CONFIGURE_ENDPOINT: u32 = 12;
const EVALUATE_CONTEXT: u32 = 13;
const RESET_ENDPOINT: u32 = 14;
const STOP_ENDPOINT: u32 = 15;
const SET_DEQUEUE_POINTER: u32 = 16;
const TRANSFER_EVENT: u32 = 32;
const COMMAND_COMPLETION: u32 = 33;
const PORT_STATUS_CHANGE: u32 = 34;
const HOST_CONTROLLER_EVENT: u32 = 37;

const TOGGLE_CYCLE: u32 = 1 << 1;
const INTERRUPT_ON_SHORT_PACKET: u32 = 1 << 2;
const INTERRUPT_ON_COMPLETION: u32 = 1 << 5;
const IMMEDIATE_DATA: u32 = 1 << 6;
/// For the data and status stages.
const DIRECTION_IN: u32 = 1 << 16;
const SETUP_WITHOUT_DATA: u32 = 0 << 16;
const SETUP_WITH_DATA_OUT: u32 = 2 << 16;
const SETUP_WITH_DATA_IN: u32 = 3 << 16;
/// The event has data from a block instead of its address. No block here asks for that.
const EVENT_DATA: u32 = 1 << 2;
const LENGTH_MASK: u32 = 0xff_ffff;

/// How a command or transfer ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompletionCode(pub u8);

impl CompletionCode {
    pub const SUCCESS: Self = Self(1);
    pub const STALL: Self = Self(6);
    pub const COMMAND_RING_STOPPED: Self = Self(24);
    pub const COMMAND_ABORTED: Self = Self(25);
    pub const SHORT_PACKET: Self = Self(13);

    pub fn has_moved_data(self) -> bool {
        self == Self::SUCCESS || self == Self::SHORT_PACKET
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Trb {
    pub parameter: u64,
    pub status: u32,
    /// Without the cycle bit.
    pub control: u32,
}

/// In [`Setup::kind`]: the device sends the data.
pub const DEVICE_TO_HOST: u8 = 1 << 7;

/// A request to a device's control endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setup {
    pub kind: u8,
    pub request: u8,
    pub value: u16,
    pub index: u16,
}

impl Trb {
    const fn command(kind: u32, parameter: u64, details: u32) -> Self {
        Self { parameter, status: 0, control: kind << TYPE_SHIFT | details }
    }

    /// Continues the ring at `target`, where the cycle bit has the other value.
    pub const fn link_to_start(target: u64) -> Self {
        Self::command(LINK, target, TOGGLE_CYCLE)
    }

    pub const fn enable_slot(slot_type: u8) -> Self {
        Self::command(ENABLE_SLOT, 0, (slot_type as u32) << 16)
    }

    pub const fn disable_slot(slot: u8) -> Self {
        Self::command(DISABLE_SLOT, 0, (slot as u32) << SLOT_SHIFT)
    }

    pub const fn address_device(slot: u8, input_context: u64) -> Self {
        Self::command(ADDRESS_DEVICE, input_context, (slot as u32) << SLOT_SHIFT)
    }

    pub const fn configure_endpoint(slot: u8, input_context: u64) -> Self {
        Self::command(CONFIGURE_ENDPOINT, input_context, (slot as u32) << SLOT_SHIFT)
    }

    pub const fn evaluate_context(slot: u8, input_context: u64) -> Self {
        Self::command(EVALUATE_CONTEXT, input_context, (slot as u32) << SLOT_SHIFT)
    }

    pub const fn reset_endpoint(slot: u8, endpoint: u8) -> Self {
        let details = (slot as u32) << SLOT_SHIFT | (endpoint as u32) << ENDPOINT_SHIFT;
        Self::command(RESET_ENDPOINT, 0, details)
    }

    pub const fn stop_endpoint(slot: u8, endpoint: u8) -> Self {
        let details = (slot as u32) << SLOT_SHIFT | (endpoint as u32) << ENDPOINT_SHIFT;
        Self::command(STOP_ENDPOINT, 0, details)
    }

    /// `position` is the address with the cycle bit in its lowest bit.
    pub const fn set_dequeue_pointer(slot: u8, endpoint: u8, position: u64) -> Self {
        let details = (slot as u32) << SLOT_SHIFT | (endpoint as u32) << ENDPOINT_SHIFT;
        Self::command(SET_DEQUEUE_POINTER, position, details)
    }

    /// The blocks of a request with `length` bytes of data at `buffer`, which can be none.
    pub fn control_transfer(setup: Setup, buffer: u64, length: u16) -> [Option<Self>; 3] {
        let [value_low, value_high] = setup.value.to_le_bytes();
        let [index_low, index_high] = setup.index.to_le_bytes();
        let [length_low, length_high] = length.to_le_bytes();
        let bytes = [
            setup.kind,
            setup.request,
            value_low,
            value_high,
            index_low,
            index_high,
            length_low,
            length_high,
        ];
        let has_data = length != 0;
        let is_answer = setup.kind & DEVICE_TO_HOST != 0;
        let stages = match (has_data, is_answer) {
            (false, _) => SETUP_WITHOUT_DATA,
            (true, true) => SETUP_WITH_DATA_IN,
            (true, false) => SETUP_WITH_DATA_OUT,
        };
        let data_direction = if is_answer { DIRECTION_IN } else { 0 };
        let setup_stage = Self {
            parameter: u64::from_le_bytes(bytes),
            status: bytes.len() as u32,
            control: SETUP << TYPE_SHIFT | IMMEDIATE_DATA | stages,
        };
        let data_stage = Self {
            parameter: buffer,
            status: length.into(),
            control: DATA << TYPE_SHIFT | data_direction | INTERRUPT_ON_SHORT_PACKET,
        };
        // Goes in the other direction than the data.
        let status_direction = if has_data && is_answer { 0 } else { DIRECTION_IN };
        let status_stage = Self {
            parameter: 0,
            status: 0,
            control: STATUS << TYPE_SHIFT | INTERRUPT_ON_COMPLETION | status_direction,
        };
        [Some(setup_stage), has_data.then_some(data_stage), Some(status_stage)]
    }

    /// One packet or more of an endpoint that isn't for control.
    pub fn normal(buffer: u64, length: u32) -> Self {
        let details = INTERRUPT_ON_COMPLETION | INTERRUPT_ON_SHORT_PACKET;
        Self { parameter: buffer, status: length, control: NORMAL << TYPE_SHIFT | details }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Transfer {
        slot: u8,
        endpoint: u8,
        /// The address of the block that ended.
        block: u64,
        code: CompletionCode,
        /// The bytes of the block that weren't transferred.
        missing: u32,
    },
    Command {
        /// The address of the command.
        block: u64,
        code: CompletionCode,
        slot: u8,
    },
    PortChange {
        port: u8,
    },
    /// Something about the controller itself, such as a full event ring.
    Controller(CompletionCode),
    Unknown,
}

impl Event {
    pub fn parse(trb: Trb) -> Self {
        let code = CompletionCode((trb.status >> 24) as u8);
        let slot = (trb.control >> SLOT_SHIFT) as u8;
        match trb.control >> TYPE_SHIFT & TYPE_MASK {
            TRANSFER_EVENT if trb.control & EVENT_DATA == 0 => Self::Transfer {
                slot,
                endpoint: (trb.control >> ENDPOINT_SHIFT & 0x1f) as u8,
                block: trb.parameter,
                code,
                missing: trb.status & LENGTH_MASK,
            },
            COMMAND_COMPLETION => Self::Command { block: trb.parameter, code, slot },
            PORT_STATUS_CHANGE => Self::PortChange { port: (trb.parameter >> 24) as u8 },
            HOST_CONTROLLER_EVENT => Self::Controller(code),
            _ => Self::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_with_data_has_three_stages() {
        let setup = Setup { kind: 0x80, request: 6, value: 0x0100, index: 0 };
        let [first, second, third] = Trb::control_transfer(setup, 0x5000, 18).map(Option::unwrap);
        assert_eq!(first.parameter, 0x0012_0000_0100_0680);
        assert_eq!((first.status, first.control), (8, 2 << 10 | 1 << 6 | 3 << 16));
        assert_eq!((second.parameter, second.status), (0x5000, 18));
        assert_eq!(second.control, 3 << 10 | 1 << 16 | 1 << 2);
        assert_eq!(third.control, 4 << 10 | 1 << 5);
    }

    #[test]
    fn data_can_go_to_the_device_too() {
        let setup = Setup { kind: 0x21, request: 9, value: 0x0200, index: 0 };
        let [first, second, third] = Trb::control_transfer(setup, 0x5000, 1).map(Option::unwrap);
        assert_eq!(first.control, 2 << 10 | 1 << 6 | 2 << 16);
        assert_eq!((second.status, second.control), (1, 3 << 10 | 1 << 2));
        assert_eq!(third.control, 4 << 10 | 1 << 5 | 1 << 16);
    }

    #[test]
    fn a_request_without_data_has_two() {
        let setup = Setup { kind: 0x21, request: 0x0b, value: 0, index: 1 };
        let [first, second, third] = Trb::control_transfer(setup, 0, 0);
        assert_eq!(first.unwrap().control, 2 << 10 | 1 << 6);
        assert_eq!(second, None);
        assert_eq!(third.unwrap().control, 4 << 10 | 1 << 5 | 1 << 16);
    }

    #[test]
    fn events_are_told_apart() {
        let event = |parameter, status, control| Event::parse(Trb { parameter, status, control });
        assert_eq!(
            event(0x1230, 13 << 24 | 5, 32 << 10 | 3 << 16 | 7 << 24),
            Event::Transfer {
                slot: 7,
                endpoint: 3,
                block: 0x1230,
                code: CompletionCode::SHORT_PACKET,
                missing: 5
            }
        );
        assert_eq!(
            event(0x40, 1 << 24, 33 << 10 | 2 << 24),
            Event::Command { block: 0x40, code: CompletionCode::SUCCESS, slot: 2 }
        );
        assert_eq!(event(9 << 24, 1 << 24, 34 << 10), Event::PortChange { port: 9 });
        assert_eq!(event(0, 21 << 24, 37 << 10), Event::Controller(CompletionCode(21)));
        assert_eq!(event(0, 0, 32 << 10 | EVENT_DATA), Event::Unknown);
        assert_eq!(event(u64::MAX, u32::MAX, u32::MAX), Event::Unknown);
    }
}
