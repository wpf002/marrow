//! The checksum of IPv4, ICMP, UDP and TCP (RFC 1071).

use abi::Address;

#[derive(Clone, Copy, Default)]
pub(crate) struct Checksum {
    sum: u64,
}

impl Checksum {
    /// Over the addresses, the protocol and the length, which UDP and TCP include in theirs.
    pub fn of_addresses(
        source: Address,
        destination: Address,
        protocol: u8,
        length: usize,
    ) -> Self {
        let sum = Self::default().add(&source).add(&destination);
        Self { sum: sum.sum + u64::from(protocol) + length as u64 }
    }

    /// `bytes` must have an even length unless it is the last part.
    pub fn add(mut self, bytes: &[u8]) -> Self {
        let mut pairs = bytes.chunks_exact(2);
        for pair in &mut pairs {
            self.sum += u64::from(pair[0]) << 8 | u64::from(pair[1]);
        }
        if let [last] = pairs.remainder() {
            self.sum += u64::from(*last) << 8;
        }
        self
    }

    /// What a packet has in its checksum field. Over a packet with the right checksum, this is 0.
    pub fn finish(self) -> u16 {
        let mut sum = self.sum;
        while sum > 0xffff {
            sum = (sum & 0xffff) + (sum >> 16);
        }
        !(sum as u16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_are_those_of_the_standard() {
        // RFC 1071, section 3.
        let bytes = [0x00, 0x01, 0xf2, 0x03, 0xf4, 0xf5, 0xf6, 0xf7];
        assert_eq!(Checksum::default().add(&bytes).finish(), !0xddf2);
        assert_eq!(Checksum::default().add(&[0xff, 0xff, 0x12]).finish(), !0x1200);
        assert_eq!(Checksum::default().finish(), 0xffff);
        let split = Checksum::default().add(&bytes[..4]).add(&bytes[4..]);
        assert_eq!(split.finish(), !0xddf2);
        let addresses = Checksum::of_addresses([1, 2, 3, 4], [5, 6, 7, 8], 17, 0x0101);
        assert_eq!(addresses.finish(), !(0x0102 + 0x0304 + 0x0506 + 0x0708 + 17 + 0x0101));
    }
}
