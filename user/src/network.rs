//! Connections, datagrams, names and the configuration of the network.

use abi::{Address, SocketAddress};
use core::fmt;

#[cfg(target_os = "none")]
pub use sockets::*;

/// Shows an address in dotted form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dotted(pub Address);

impl fmt::Display for Dotted {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d] = self.0;
        write!(formatter, "{a}.{b}.{c}.{d}")
    }
}

/// Shows an address in dotted form and the port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DottedPort(pub SocketAddress);

impl fmt::Display for DottedPort {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}:{}", Dotted(self.0.address), self.0.port)
    }
}

/// Takes four decimal numbers from 0 to 255 with dots in between. Zeros in front are refused, because
/// some systems take such a number for an octal one.
pub fn parse_address(text: &str) -> Option<Address> {
    let mut address = Address::default();
    let mut parts = text.split('.');
    for byte in &mut address {
        *byte = parse_decimal(parts.next()?)?.try_into().ok()?;
    }
    parts.next().is_none().then_some(address)
}

/// A port that a program can name, from 1 on.
pub fn parse_port(text: &str) -> Option<u16> {
    parse_decimal(text).filter(|&port| port != 0)
}

/// An address and how many of its bits all machines of the network share, such as `10.0.2.15/24`.
pub fn parse_network(text: &str) -> Option<(Address, u32)> {
    let (address, length) = text.split_once('/')?;
    Some((parse_address(address)?, parse_decimal(length)?.into()))
}

fn parse_decimal(text: &str) -> Option<u16> {
    let is_plain = text.bytes().all(|byte| byte.is_ascii_digit());
    let has_zero_in_front = text.len() > 1 && text.starts_with('0');
    if is_plain && !has_zero_in_front { text.parse().ok() } else { None }
}

#[cfg(target_os = "none")]
mod sockets {
    use crate::files::File;
    use crate::system::{WaitLimit, call};
    use abi::limits::RESOLVED_ADDRESSES;
    use abi::{
        Address, Call, DatagramKind, Error, RawNetworkConfiguration, RawNetworkStatus,
        RawSocketAddresses, SocketAddress,
    };

    /// A TCP connection. Dropping it closes it, after what was written has been sent.
    #[derive(Debug, PartialEq, Eq)]
    pub struct Connection(File);

    impl Connection {
        /// Returns once the peer has accepted.
        pub fn open(peer: SocketAddress, limit: WaitLimit) -> Result<Self, Error> {
            // SAFETY: the call uses no memory.
            unsafe { call(Call::Connect, [peer.to_bits(), limit.nanoseconds()]) }.map(own).map(Self)
        }

        /// Reads and writes the data of the connection.
        pub fn stream(&self) -> &File {
            &self.0
        }

        /// Tells the peer that no more data comes.
        pub fn shut_down(&self) -> Result<(), Error> {
            // SAFETY: the call uses no memory.
            unsafe { call(Call::ShutDown, [self.0.descriptor()]) }.map(drop)
        }

        pub fn set_timeout(&self, limit: WaitLimit) -> Result<(), Error> {
            set_timeout(&self.0, limit)
        }

        pub fn addresses(&self) -> Result<RawSocketAddresses, Error> {
            addresses(&self.0)
        }
    }

    /// Waits for connections. Dropping it closes it.
    #[derive(Debug, PartialEq, Eq)]
    pub struct Listener(File);

    impl Listener {
        /// With port 0 the kernel chooses one.
        pub fn open(local: SocketAddress, backlog: usize) -> Result<Self, Error> {
            // SAFETY: the call uses no memory.
            unsafe { call(Call::Listen, [local.to_bits(), backlog as u64]) }.map(own).map(Self)
        }

        pub fn accept(&self) -> Result<(Connection, SocketAddress), Error> {
            let mut peer = [0; SocketAddress::BYTES];
            // SAFETY: the kernel writes only to `peer`, which is borrowed for this alone.
            let descriptor =
                unsafe { call(Call::Accept, [self.0.descriptor(), peer.as_mut_ptr() as u64]) }?;
            Ok((Connection(own(descriptor)), from_kernel(peer)))
        }

        /// For a child that is to share the socket.
        pub fn file(&self) -> &File {
            &self.0
        }

        pub fn set_timeout(&self, limit: WaitLimit) -> Result<(), Error> {
            set_timeout(&self.0, limit)
        }

        pub fn addresses(&self) -> Result<RawSocketAddresses, Error> {
            addresses(&self.0)
        }
    }

    /// A socket for UDP or ICMP echo. Dropping it closes it.
    #[derive(Debug, PartialEq, Eq)]
    pub struct Datagram(File);

    impl Datagram {
        /// With port 0 the kernel chooses one.
        pub fn open(kind: DatagramKind, local: SocketAddress) -> Result<Self, Error> {
            // SAFETY: the call uses no memory.
            unsafe { call(Call::OpenDatagram, [kind as u64, local.to_bits()]) }.map(own).map(Self)
        }

        pub fn send_to(&self, data: &[u8], peer: SocketAddress) -> Result<(), Error> {
            let (address, length) = (data.as_ptr() as u64, data.len() as u64);
            let arguments = [self.0.descriptor(), address, length, peer.to_bits()];
            // SAFETY: the kernel only reads the data.
            unsafe { call(Call::SendTo, arguments) }.map(drop)
        }

        /// Returns how many bytes of the datagram are in the buffer, and who sent it.
        pub fn receive_from(&self, buffer: &mut [u8]) -> Result<(usize, SocketAddress), Error> {
            let mut sender = [0; SocketAddress::BYTES];
            let (address, length) = (buffer.as_mut_ptr() as u64, buffer.len() as u64);
            let arguments = [self.0.descriptor(), address, length, sender.as_mut_ptr() as u64];
            // SAFETY: the kernel writes only to the buffer and to `sender`, which are borrowed for
            // this alone.
            let count = unsafe { call(Call::ReceiveFrom, arguments) }?;
            Ok((count as usize, from_kernel(sender)))
        }

        /// For a child that is to share the socket.
        pub fn file(&self) -> &File {
            &self.0
        }

        pub fn set_timeout(&self, limit: WaitLimit) -> Result<(), Error> {
            set_timeout(&self.0, limit)
        }

        pub fn addresses(&self) -> Result<RawSocketAddresses, Error> {
            addresses(&self.0)
        }
    }

    fn own(descriptor: u64) -> File {
        File::from_descriptor(descriptor as u32)
    }

    fn from_kernel(bytes: [u8; SocketAddress::BYTES]) -> SocketAddress {
        SocketAddress::from_bytes(bytes).expect("the kernel writes only valid addresses")
    }

    fn set_timeout(socket: &File, limit: WaitLimit) -> Result<(), Error> {
        // SAFETY: the call uses no memory.
        unsafe { call(Call::SetTimeout, [socket.descriptor(), limit.nanoseconds()]) }.map(drop)
    }

    fn addresses(socket: &File) -> Result<RawSocketAddresses, Error> {
        let mut addresses = RawSocketAddresses::default();
        let arguments = [socket.descriptor(), &raw mut addresses as u64];
        // SAFETY: the kernel writes only to `addresses`, which is borrowed for this alone.
        unsafe { call(Call::SocketAddresses, arguments) }?;
        Ok(addresses)
    }

    /// The addresses of a name. There is at least one.
    pub struct Resolved {
        addresses: [Address; RESOLVED_ADDRESSES],
        count: usize,
    }

    impl Resolved {
        pub fn all(&self) -> &[Address] {
            &self.addresses[..self.count]
        }

        pub fn first(&self) -> Address {
            self.addresses[0]
        }
    }

    /// Also takes an address in dotted form.
    pub fn resolve(name: &str, limit: WaitLimit) -> Result<Resolved, Error> {
        let mut addresses = [Address::default(); RESOLVED_ADDRESSES];
        let arguments = [
            name.as_ptr() as u64,
            name.len() as u64,
            addresses.as_mut_ptr() as u64,
            limit.nanoseconds(),
        ];
        // SAFETY: the kernel only reads the name, and writes only to `addresses`, which is borrowed
        // for this alone.
        let count = unsafe { call(Call::Resolve, arguments) }? as usize;
        Ok(Resolved { addresses, count })
    }

    pub fn status() -> Result<RawNetworkStatus, Error> {
        let mut status = RawNetworkStatus::default();
        // SAFETY: the kernel writes only to `status`, which is borrowed for this alone. Every
        // field can hold any number.
        unsafe { call(Call::NetworkStatus, [&raw mut status as u64]) }?;
        Ok(status)
    }

    pub fn configure(configuration: &RawNetworkConfiguration) -> Result<(), Error> {
        let bytes = configuration.to_bytes();
        // SAFETY: the kernel only reads the configuration.
        unsafe { call(Call::ConfigureNetwork, [bytes.as_ptr() as u64]) }.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_read_as_they_are_shown() {
        for address in [[0; 4], [10, 0, 2, 15], [255; 4], [127, 0, 0, 1]] {
            assert_eq!(parse_address(&Dotted(address).to_string()), Some(address));
        }
        let socket = DottedPort(SocketAddress::new([10, 0, 2, 15], 80));
        assert_eq!(socket.to_string(), "10.0.2.15:80");
        for text in ["", "1.2.3", "1.2.3.4.5", "1.2.3.256", "1.2.3.", "1.2.3.+4", "01.2.3.4", "a"] {
            assert_eq!(parse_address(text), None, "{text:?}");
        }
    }

    #[test]
    fn ports_and_networks_are_checked() {
        assert_eq!(parse_port("1"), Some(1));
        assert_eq!(parse_port("65535"), Some(u16::MAX));
        for text in ["", "0", "65536", "-1", "080", "http"] {
            assert_eq!(parse_port(text), None, "{text:?}");
        }
        assert_eq!(parse_network("10.0.2.15/24"), Some(([10, 0, 2, 15], 24)));
        for text in ["10.0.2.15", "10.0.2.15/", "10.0.2/24", "10.0.2.15/24/1"] {
            assert_eq!(parse_network(text), None, "{text:?}");
        }
    }
}
