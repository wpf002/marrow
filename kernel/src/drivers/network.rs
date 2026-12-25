//! What every network card driver offers.

use alloc::string::String;
use core::fmt;
use core::time::Duration;

/// Two addresses and the type.
pub const HEADER_SIZE: usize = 14;
/// The largest frame without a VLAN tag. Lengths here never include the checksum at the end.
pub const LARGEST_FRAME: usize = 1514;
/// Shorter frames go out with zeros up to this length.
pub const SMALLEST_FRAME_ON_WIRE: usize = 60;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MacAddress(pub [u8; 6]);

impl MacAddress {
    /// False for group addresses and zero, which no card can have as its own.
    pub fn is_valid_for_card(self) -> bool {
        const GROUP: u8 = 1;
        self.0[0] & GROUP == 0 && self.0 != [0; 6]
    }
}

impl fmt::Display for MacAddress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, e, f] = self.0;
        write!(formatter, "{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{f:02x}")
    }
}

impl fmt::Debug for MacAddress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkState {
    Down,
    /// With the speed in Mbit/s, if the card knows it.
    Up(Option<u32>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendError {
    /// Shorter than its header or longer than [`LARGEST_FRAME`].
    FrameLength(usize),
    /// The card hasn't sent enough of the earlier frames yet.
    QueueFull,
    LinkDown,
    /// The card has failed for good.
    Unavailable,
}

impl fmt::Display for SendError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FrameLength(length) => write!(formatter, "a frame can't have {length} bytes"),
            Self::QueueFull => formatter.write_str("the send queue is full"),
            Self::LinkDown => formatter.write_str("the link is down"),
            Self::Unavailable => formatter.write_str("the network card has failed"),
        }
    }
}

/// Frames since the driver started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetworkCounters {
    pub sent: u64,
    pub received: u64,
    /// Arrived intact, but had to be dropped because nobody took them in time.
    pub dropped: u64,
    /// The card reported an error, or gave a length that can't be right.
    pub malformed: u64,
}

/// An Ethernet card. All methods can be called by any thread.
pub trait NetworkDevice: Send + Sync {
    /// Unique in this boot, such as `net0`.
    fn name(&self) -> &str;

    fn mac_address(&self) -> MacAddress;

    fn link_state(&self) -> LinkState;

    /// Queues a frame and returns. The card pads short ones.
    fn send(&self, frame: &[u8]) -> Result<(), SendError>;

    /// Waits up to `timeout` for a frame. Copies it to `buffer` and returns its length, which can
    /// include padding. Frames that arrive while nobody waits are kept in a queue of fixed size.
    fn receive(&self, buffer: &mut [u8; LARGEST_FRAME], timeout: Duration) -> Option<usize>;

    fn counters(&self) -> NetworkCounters;
}

pub fn check_frame_length(frame: &[u8]) -> Result<(), SendError> {
    if (HEADER_SIZE..=LARGEST_FRAME).contains(&frame.len()) {
        Ok(())
    } else {
        Err(SendError::FrameLength(frame.len()))
    }
}

/// `net` and a number that no other card has in this boot.
pub fn next_name() -> String {
    use core::sync::atomic::{AtomicU32, Ordering};
    static NEXT_NUMBER: AtomicU32 = AtomicU32::new(0);
    alloc::format!("net{}", NEXT_NUMBER.fetch_add(1, Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_addresses_are_checked_and_printed() {
        let address = MacAddress([0x52, 0x54, 0, 0x12, 0x34, 0xff]);
        assert!(address.is_valid_for_card());
        assert_eq!(address.to_string(), "52:54:00:12:34:ff");
        assert!(!MacAddress([0; 6]).is_valid_for_card());
        assert!(!MacAddress([0xff; 6]).is_valid_for_card());
        assert!(!MacAddress([1, 0, 0x5e, 0, 0, 1]).is_valid_for_card());
    }

    #[test]
    fn frames_have_a_header_and_fit() {
        for (length, is_accepted) in
            [(0, false), (13, false), (14, true), (1514, true), (1515, false)]
        {
            assert_eq!(check_frame_length(&vec![0; length]).is_ok(), is_accepted, "{length}");
        }
    }
}
