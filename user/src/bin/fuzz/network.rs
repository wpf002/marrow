//! The calls for sockets and the network.

use abi::{Call, RawNetworkConfiguration, SocketAddress};
use user::system;

use crate::program::{Fuzzer, SCRATCH, text_range};

/// In nanoseconds. A connection opens once the kernel's own thread has had its turn, after those
/// of the other programs.
pub const LONGEST_NETWORK_WAIT: u64 = 100_000_000;

/// Where the sockets listen that other calls look for. Programs that run at the same time have
/// different process ids, and so different addresses.
fn meeting_place() -> u64 {
    const FIRST_PORT: u64 = 7000;
    const PORTS: u64 = 1000;
    let port = FIRST_PORT + system::process_id() % PORTS;
    SocketAddress::new([127, 0, 0, 1], port as u16).to_bits()
}

/// Leaves something to accept at the meeting place, even if the connection is closed by then.
fn leave_a_connection() {
    let arguments = [meeting_place(), LONGEST_NETWORK_WAIT];
    // SAFETY: the call uses no memory.
    if let Ok(connection) = unsafe { system::call(Call::Connect, arguments) } {
        // SAFETY: as above.
        let closed = unsafe { system::call(Call::Close, [connection]) };
        assert_eq!(closed, Ok(0));
    }
}

impl Fuzzer {
    /// Replaces arguments with some that could make the call succeed.
    pub fn make_network_call_plausible(
        &mut self,
        call: Call,
        scratch: u64,
        arguments: &mut [u64; 6],
    ) {
        let [first, second, third, fourth, ..] = arguments;
        // Low ones are most likely to be open.
        let descriptor = self.random.below(8);
        match call {
            Call::Connect => {
                [*first, *second] = [meeting_place(), self.pick([0, LONGEST_NETWORK_WAIT])];
            }
            Call::Listen => {
                *first = self.pick([0, meeting_place(), meeting_place()]);
                *second = self.random.below(20);
            }
            Call::Accept | Call::SocketAddresses => {
                [*first, *second] = [self.pick([descriptor, self.listener]), scratch];
            }
            Call::OpenDatagram => {
                let port = self.pick([0, meeting_place()]);
                [*first, *second] = [1 + self.random.below(2), port];
            }
            Call::SendTo | Call::ReceiveFrom => {
                [*first, *second] = [self.pick([descriptor, self.datagram]), scratch];
                *third = self.pick([0, 1, 1472, 1473]);
                let is_sending = call == Call::SendTo;
                *fourth = if is_sending { meeting_place() } else { scratch };
            }
            Call::ShutDown => *first = self.pick([descriptor, self.connection]),
            Call::SetTimeout => [*first, *second] = [descriptor, 0],
            Call::Resolve => {
                let index = self.random.below(3) as usize;
                [*first, *second] = text_range(["localhost", "10.1.2.3", "a..b"][index]);
                [*third, *fourth] = [scratch, 0];
            }
            Call::NetworkStatus => *first = scratch,
            Call::ConfigureNetwork => {
                let mode = self.random.below(4) as u32;
                let configuration = RawNetworkConfiguration { mode, ..Default::default() };
                let place = &raw mut SCRATCH;
                // SAFETY: the configuration fits, any address is good enough for this, and only
                // calls use the memory otherwise.
                unsafe {
                    place.cast::<RawNetworkConfiguration>().write_unaligned(configuration);
                }
                *first = place as u64;
            }
            _ => {}
        }
    }

    pub fn check_network_call(&mut self, call: Call, value: u64, arguments: &[u64; 6]) {
        let [first, second, third, ..] = *arguments;
        match call {
            Call::Connect | Call::Listen | Call::Accept | Call::OpenDatagram => {
                // Otherwise a later call could wait without end.
                // SAFETY: the call uses no memory.
                let limited = unsafe { system::call(Call::SetTimeout, [value, 0]) };
                assert_eq!(limited, Ok(0));
                if matches!(call, Call::Connect | Call::Accept) {
                    self.connection = value;
                }
                if call == Call::Listen && first == meeting_place() {
                    self.listener = value;
                    leave_a_connection();
                }
                if call == Call::OpenDatagram && second == meeting_place() {
                    self.datagram = value;
                    let arguments = [value, 0, 0, meeting_place()];
                    // SAFETY: an empty datagram uses no memory. It may fail, because
                    // this only leaves something to receive if it can.
                    let _ = unsafe { system::call(Call::SendTo, arguments) };
                }
            }
            Call::SendTo => assert_eq!(value, third),
            Call::ReceiveFrom => assert!(value <= third),
            Call::ShutDown
            | Call::SetTimeout
            | Call::SocketAddresses
            | Call::NetworkStatus
            | Call::ConfigureNetwork => assert_eq!(value, 0),
            Call::Resolve => assert_eq!(value, 1),
            _ => unreachable!("{call:?} isn't a call for the network"),
        }
    }
}
