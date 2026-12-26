//! What the calls for the network take and give.

/// An IPv4 address, first byte first.
pub type Address = [u8; 4];

/// An IPv4 address with a port. It fits into one register, so calls take it by value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SocketAddress {
    pub address: Address,
    pub port: u16,
}

impl SocketAddress {
    /// How many bytes the calls write to memory for one.
    pub const BYTES: usize = size_of::<u64>();

    pub const fn new(address: Address, port: u16) -> Self {
        Self { address, port }
    }

    /// The address is in the lowest 32 bits, with its first byte the lowest, and the port above it.
    pub const fn to_bits(self) -> u64 {
        u32::from_le_bytes(self.address) as u64 | (self.port as u64) << 32
    }

    /// `None` if one of the highest 16 bits is set.
    pub const fn from_bits(bits: u64) -> Option<Self> {
        if bits >> 48 != 0 {
            return None;
        }
        Some(Self { address: (bits as u32).to_le_bytes(), port: (bits >> 32) as u16 })
    }

    /// As the calls write it to memory.
    pub const fn to_bytes(self) -> [u8; Self::BYTES] {
        self.to_bits().to_le_bytes()
    }

    pub const fn from_bytes(bytes: [u8; Self::BYTES]) -> Option<Self> {
        Self::from_bits(u64::from_le_bytes(bytes))
    }
}

/// What a descriptor from `OpenDatagram` sends and receives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub enum DatagramKind {
    Udp = 1,
    /// ICMP echo requests go out and the replies come in. In place of a port, an address has the
    /// sequence number of the request.
    Echo = 2,
}

impl DatagramKind {
    pub const fn from_number(number: u64) -> Option<Self> {
        match number {
            1 => Some(Self::Udp),
            2 => Some(Self::Echo),
            _ => None,
        }
    }
}

/// Both ends of a connection, or the local end of another socket with a peer of zeros.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct RawSocketAddresses {
    /// As [`SocketAddress::to_bits`] gives it.
    pub local: u64,
    pub peer: u64,
}

impl RawSocketAddresses {
    pub fn to_bytes(self) -> [u8; size_of::<Self>()] {
        let mut bytes = [0; size_of::<Self>()];
        bytes[..8].copy_from_slice(&self.local.to_le_bytes());
        bytes[8..].copy_from_slice(&self.peer.to_le_bytes());
        bytes
    }
}

/// Where the network card's address comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum NetworkMode {
    /// The card has no address. Programs can still reach each other through 127.0.0.1.
    Off = 0,
    #[default]
    Dhcp = 1,
    Static = 2,
}

impl NetworkMode {
    pub const fn from_number(number: u32) -> Option<Self> {
        match number {
            0 => Some(Self::Off),
            1 => Some(Self::Dhcp),
            2 => Some(Self::Static),
            _ => None,
        }
    }
}

/// What the DHCP client does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum LeaseState {
    /// The mode isn't [`NetworkMode::Dhcp`], or there is no card or no link.
    #[default]
    Idle = 0,
    /// Looks for a server.
    Discovering = 1,
    /// Has asked for the address of an offer.
    Requesting = 2,
    /// Asks the network whether another machine uses the address.
    Checking = 3,
    Bound = 4,
    /// Asks the server for more time.
    Renewing = 5,
    /// Asks any server for more time.
    Rebinding = 6,
    /// Asks whether the address from before the link was lost is still right.
    Confirming = 7,
}

impl LeaseState {
    pub const ALL: [Self; 8] = [
        Self::Idle,
        Self::Discovering,
        Self::Requesting,
        Self::Checking,
        Self::Bound,
        Self::Renewing,
        Self::Rebinding,
        Self::Confirming,
    ];

    pub fn from_number(number: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|state| *state as u32 == number)
    }
}

/// Name servers that the kernel keeps.
pub const NAME_SERVERS: usize = 3;

/// What `ConfigureNetwork` takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct RawNetworkConfiguration {
    /// A [`NetworkMode`]. Everything else must be zero unless it is [`NetworkMode::Static`].
    pub mode: u32,
    /// Leading bits of the address that all machines of the network share, from 1 to 30.
    pub prefix_length: u32,
    pub address: Address,
    /// Zeros if there is none.
    pub gateway: Address,
    /// Zeros in the places that aren't used.
    pub name_servers: [Address; NAME_SERVERS],
}

impl RawNetworkConfiguration {
    pub fn to_bytes(self) -> [u8; size_of::<Self>()] {
        let mut bytes = [0; size_of::<Self>()];
        bytes[..4].copy_from_slice(&self.mode.to_le_bytes());
        bytes[4..8].copy_from_slice(&self.prefix_length.to_le_bytes());
        bytes[8..12].copy_from_slice(&self.address);
        bytes[12..16].copy_from_slice(&self.gateway);
        bytes[16..].copy_from_slice(self.name_servers.as_flattened());
        bytes
    }

    pub fn from_bytes(bytes: &[u8; size_of::<Self>()]) -> Self {
        let part = |start: usize| core::array::from_fn(|index| bytes[start + index]);
        Self {
            mode: u32::from_le_bytes(part(0)),
            prefix_length: u32::from_le_bytes(part(4)),
            address: part(8),
            gateway: part(12),
            name_servers: core::array::from_fn(|index| part(16 + 4 * index)),
        }
    }
}

/// What `NetworkStatus` writes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct RawNetworkStatus {
    /// What applies now. The address is zeros while the card has none.
    pub configuration: RawNetworkConfiguration,
    /// A [`LeaseState`].
    pub lease_state: u32,
    /// 1 if there is a network card.
    pub has_card: u32,
    /// 1 if the card has a link.
    pub is_link_up: u32,
    /// Seconds until the lease ends, or `u64::MAX` if there is none or it has no end.
    pub lease_seconds: u64,
    /// That of the card, followed by two zeros.
    pub hardware_address: [u8; 8],
    pub frames_sent: u64,
    pub frames_received: u64,
    /// Frames and packets that were dropped, because they were malformed or there was no room.
    pub dropped: u64,
    /// Connections in every state, also those that no program has any more.
    pub connections: u32,
    pub listeners: u32,
    pub datagram_sockets: u32,
    /// Connections that a peer has begun and not confirmed yet.
    pub half_open: u32,
}

impl RawNetworkStatus {
    pub fn to_bytes(self) -> [u8; size_of::<Self>()] {
        const CONFIGURATION_SIZE: usize = size_of::<RawNetworkConfiguration>();
        let mut bytes = [0; size_of::<Self>()];
        let (configuration, rest) = bytes.split_at_mut(CONFIGURATION_SIZE);
        configuration.copy_from_slice(&self.configuration.to_bytes());
        let (states, rest) = rest.split_at_mut(12);
        let fields = [self.lease_state, self.has_card, self.is_link_up];
        copy_numbers(states, fields.map(u32::to_le_bytes));
        let (numbers, counts) = rest.split_at_mut(40);
        let hardware_address = u64::from_le_bytes(self.hardware_address);
        let fields = [
            self.lease_seconds,
            hardware_address,
            self.frames_sent,
            self.frames_received,
            self.dropped,
        ];
        copy_numbers(numbers, fields.map(u64::to_le_bytes));
        let fields = [self.connections, self.listeners, self.datagram_sockets, self.half_open];
        copy_numbers(counts, fields.map(u32::to_le_bytes));
        bytes
    }
}

fn copy_numbers<const SIZE: usize, const COUNT: usize>(
    target: &mut [u8],
    numbers: [[u8; SIZE]; COUNT],
) {
    for (target, number) in target.chunks_exact_mut(SIZE).zip(numbers) {
        target.copy_from_slice(&number);
    }
}

// Without padding, all bytes of a value are initialized.
const _: () = {
    assert!(size_of::<RawSocketAddresses>() == 16);
    assert!(size_of::<RawNetworkConfiguration>() == 28);
    assert!(size_of::<RawNetworkStatus>() == 28 + 12 + 40 + 16);
};

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::offset_of;

    #[test]
    fn socket_addresses_fit_into_a_register() {
        let address = SocketAddress::new([10, 0, 2, 15], 0x1234);
        assert_eq!(address.to_bits(), 0x1234_0f02_000a);
        assert_eq!(SocketAddress::from_bits(address.to_bits()), Some(address));
        assert_eq!(SocketAddress::from_bytes(address.to_bytes()), Some(address));
        assert_eq!(address.to_bytes(), [10, 0, 2, 15, 0x34, 0x12, 0, 0]);
        let highest = SocketAddress::new([255; 4], u16::MAX);
        assert_eq!(SocketAddress::from_bits(highest.to_bits()), Some(highest));
        for bit in 48..64 {
            assert_eq!(SocketAddress::from_bits(address.to_bits() | 1 << bit), None);
        }
    }

    #[test]
    fn numbers_name_kinds_modes_and_states() {
        for kind in [DatagramKind::Udp, DatagramKind::Echo] {
            assert_eq!(DatagramKind::from_number(kind as u64), Some(kind));
        }
        assert_eq!(DatagramKind::from_number(0), None);
        assert_eq!(DatagramKind::from_number(1 << 32 | 1), None);
        for mode in [NetworkMode::Off, NetworkMode::Dhcp, NetworkMode::Static] {
            assert_eq!(NetworkMode::from_number(mode as u32), Some(mode));
        }
        assert_eq!(NetworkMode::from_number(3), None);
        for state in LeaseState::ALL {
            assert_eq!(LeaseState::from_number(state as u32), Some(state));
        }
        assert_eq!(LeaseState::from_number(8), None);
    }

    #[test]
    fn a_configuration_survives_its_bytes() {
        let configuration = RawNetworkConfiguration {
            mode: 2,
            prefix_length: 24,
            address: [1, 2, 3, 4],
            gateway: [5, 6, 7, 8],
            name_servers: [[9; 4], [10; 4], [11; 4]],
        };
        let bytes = configuration.to_bytes();
        assert_eq!(RawNetworkConfiguration::from_bytes(&bytes), configuration);
        assert_eq!(bytes[..10], [2, 0, 0, 0, 24, 0, 0, 0, 1, 2]);
        assert_eq!(offset_of!(RawNetworkConfiguration, gateway), 12);
        assert_eq!(offset_of!(RawNetworkConfiguration, name_servers), 16);
    }

    #[test]
    fn status_bytes_lie_where_the_fields_do() {
        let status = RawNetworkStatus {
            lease_state: 1,
            has_card: 2,
            is_link_up: 3,
            lease_seconds: 4,
            hardware_address: [5, 0, 0, 0, 0, 6, 0, 0],
            frames_sent: 7,
            frames_received: 8,
            dropped: 9,
            connections: 10,
            listeners: 11,
            datagram_sockets: 12,
            half_open: 13,
            ..RawNetworkStatus::default()
        };
        let bytes = status.to_bytes();
        for (offset, value) in [
            (offset_of!(RawNetworkStatus, lease_state), 1),
            (offset_of!(RawNetworkStatus, has_card), 2),
            (offset_of!(RawNetworkStatus, is_link_up), 3),
            (offset_of!(RawNetworkStatus, lease_seconds), 4),
            (offset_of!(RawNetworkStatus, hardware_address), 5),
            (offset_of!(RawNetworkStatus, hardware_address) + 5, 6),
            (offset_of!(RawNetworkStatus, frames_sent), 7),
            (offset_of!(RawNetworkStatus, frames_received), 8),
            (offset_of!(RawNetworkStatus, dropped), 9),
            (offset_of!(RawNetworkStatus, connections), 10),
            (offset_of!(RawNetworkStatus, listeners), 11),
            (offset_of!(RawNetworkStatus, datagram_sockets), 12),
            (offset_of!(RawNetworkStatus, half_open), 13),
        ] {
            assert_eq!(bytes[offset], value, "byte {offset}");
        }
        assert_eq!(bytes.iter().filter(|&&byte| byte != 0).count(), 13);
    }
}
