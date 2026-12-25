//! The registers of a host bus adapter and its ports, as the AHCI specification numbers them.

pub const CAPABILITIES: u64 = 0x00;
pub const GLOBAL_CONTROL: u64 = 0x04;
pub const PENDING_PORTS: u64 = 0x08;
pub const IMPLEMENTED_PORTS: u64 = 0x0c;
pub const EXTENDED_CAPABILITIES: u64 = 0x24;
pub const HANDOFF: u64 = 0x28;
/// The end of the registers that are not a port's.
pub const PORTS: u64 = 0x100;
pub const PORT_SIZE: u64 = 0x80;
pub const MOST_PORTS: u32 = 32;

pub const CAPABILITY_64_BIT_ADDRESSES: u32 = 1 << 31;

pub const CONTROL_RESET: u32 = 1 << 0;
pub const CONTROL_INTERRUPTS: u32 = 1 << 1;
pub const CONTROL_AHCI: u32 = 1 << 31;

pub const EXTENDED_CAPABILITY_HANDOFF: u32 = 1 << 0;
pub const HANDOFF_FIRMWARE_OWNS: u32 = 1 << 0;
pub const HANDOFF_KERNEL_OWNS: u32 = 1 << 1;
pub const HANDOFF_FIRMWARE_BUSY: u32 = 1 << 4;

/// What a register of a missing device reads as.
pub const GONE: u32 = u32::MAX;

/// Registers of a port, from its start.
pub const COMMAND_LIST: u64 = 0x00;
pub const RECEIVED_FIS: u64 = 0x08;
pub const INTERRUPT_STATUS: u64 = 0x10;
pub const INTERRUPT_ENABLE: u64 = 0x14;
pub const COMMAND: u64 = 0x18;
pub const TASK_FILE: u64 = 0x20;
pub const SIGNATURE: u64 = 0x24;
pub const LINK_STATUS: u64 = 0x28;
pub const LINK_CONTROL: u64 = 0x2c;
pub const LINK_ERROR: u64 = 0x30;
pub const COMMAND_ISSUE: u64 = 0x38;

pub const COMMAND_START: u32 = 1 << 0;
pub const COMMAND_SPIN_UP: u32 = 1 << 1;
pub const COMMAND_POWER_ON: u32 = 1 << 2;
pub const COMMAND_RECEIVE: u32 = 1 << 4;
pub const COMMAND_RECEIVE_RUNNING: u32 = 1 << 14;
pub const COMMAND_LIST_RUNNING: u32 = 1 << 15;
/// Lets the adapter put the link to sleep by itself.
pub const COMMAND_AGGRESSIVE_POWER: u32 = 1 << 26;
pub const COMMAND_LINK_MASK: u32 = 0xf << 28;
pub const COMMAND_LINK_ACTIVE: u32 = 1 << 28;

pub const TASK_DATA_REQUEST: u32 = 1 << 3;
pub const TASK_BUSY: u32 = 1 << 7;
/// The drive received data with a wrong checksum.
pub const TASK_DAMAGED_TRANSFER: u32 = 1 << 15;
/// The drive's status and error, without reserved bits.
pub const TASK_STATUS_MASK: u32 = 0xffff;

/// The low half byte says what is on the link, and the third one whether it is awake.
const LINK_DETECTION_MASK: u32 = 0xf;
const LINK_POWER_MASK: u32 = 0xf00;
const LINK_ESTABLISHED: u32 = 3;
const LINK_ACTIVE: u32 = 1 << 8;

pub const LINK_CONTROL_RESET: u32 = 1;
/// Neither the drive nor the adapter may put the link to sleep.
pub const LINK_CONTROL_STAY_AWAKE: u32 = 3 << 8;

const INTERRUPT_OVERFLOW: u32 = 1 << 24;
const INTERRUPT_INTERFACE: u32 = 1 << 27;
const INTERRUPT_HOST_DATA: u32 = 1 << 28;
const INTERRUPT_HOST_FATAL: u32 = 1 << 29;
pub const INTERRUPT_TASK_FILE: u32 = 1 << 30;
const INTERRUPT_LINK_CHANGE: u32 = 1 << 22;
const INTERRUPT_CONNECTION_CHANGE: u32 = 1 << 6;
/// They follow the two bits of the link's errors.
pub const INTERRUPT_LINK_CHANGES: u32 = INTERRUPT_LINK_CHANGE | INTERRUPT_CONNECTION_CHANGE;
pub const LINK_ERROR_CHANGES: u32 = 1 << 26 | 1 << 16;
/// The four ways in which a drive can end a command, and the end of a described piece of memory.
const INTERRUPT_ENDS: u32 = 0b10_1111;

/// Each of these stops the port or ends its command.
pub const INTERRUPT_ERRORS: u32 = INTERRUPT_OVERFLOW
    | INTERRUPT_INTERFACE
    | INTERRUPT_HOST_DATA
    | INTERRUPT_HOST_FATAL
    | INTERRUPT_TASK_FILE;
pub const INTERRUPTS_IN_USE: u32 = INTERRUPT_ENDS | INTERRUPT_LINK_CHANGES | INTERRUPT_ERRORS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// Nothing is connected, or the port is switched off.
    Empty,
    /// Something is there, but it can't be talked to, at least not yet.
    NotReady,
    Active,
}

impl Link {
    pub fn from_status(status: u32) -> Self {
        /// The port is switched off, or runs a loop back to itself.
        const OFFLINE: u32 = 4;
        match status & LINK_DETECTION_MASK {
            0 | OFFLINE => Self::Empty,
            LINK_ESTABLISHED if status & LINK_POWER_MASK == LINK_ACTIVE => Self::Active,
            _ if status == GONE => Self::Empty,
            _ => Self::NotReady,
        }
    }
}

/// What a drive says about its kind after a reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveKind {
    Ata,
    /// An optical drive, for example.
    Atapi,
    PortMultiplier,
    EnclosureBridge,
    Unknown(u32),
}

impl DriveKind {
    pub fn from_signature(signature: u32) -> Self {
        match signature {
            0x0000_0101 => Self::Ata,
            0xeb14_0101 => Self::Atapi,
            0x9669_0101 => Self::PortMultiplier,
            0xc33c_0101 => Self::EnclosureBridge,
            other => Self::Unknown(other),
        }
    }
}

/// The numbers of the ports that exist and whose registers do.
pub fn existing_ports(implemented: u32, register_length: u64) -> impl Iterator<Item = u32> {
    (0..MOST_PORTS)
        .filter(move |port| implemented & 1 << port != 0)
        .filter(move |port| port_offset(*port) + PORT_SIZE <= register_length)
}

pub fn port_offset(port: u32) -> u64 {
    PORTS + u64::from(port) * PORT_SIZE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_is_usable_only_when_established_and_awake() {
        for (status, expected) in [
            (0x000, Link::Empty),
            (0x004, Link::Empty),
            (0x001, Link::NotReady),
            (0x133, Link::Active),
            (0x123, Link::Active),
            (0x223, Link::NotReady),
            (0x623, Link::NotReady),
            (GONE, Link::Empty),
        ] {
            assert_eq!(Link::from_status(status), expected, "{status:#x}");
        }
    }

    #[test]
    fn ports_outside_the_registers_do_not_exist() {
        let ports = |implemented, length| existing_ports(implemented, length).collect::<Vec<_>>();
        assert_eq!(ports(0b10_0101, 0x1000), [0, 2, 5]);
        assert_eq!(ports(u32::MAX, 0x400), [0, 1, 2, 3, 4, 5]);
        assert_eq!(ports(u32::MAX, 0x1100).len(), 32);
        assert_eq!(ports(0, 0x1100), []);
        assert_eq!(ports(u32::MAX, 0x100), []);
    }

    #[test]
    fn drives_are_told_apart() {
        assert_eq!(DriveKind::from_signature(0x101), DriveKind::Ata);
        assert_eq!(DriveKind::from_signature(0xeb14_0101), DriveKind::Atapi);
        assert_eq!(DriveKind::from_signature(GONE), DriveKind::Unknown(GONE));
    }
}
