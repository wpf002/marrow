//! Where the device's structures are, and which of its features the driver takes.

/// What the driver reads of a capability.
pub const CAPABILITY_WORDS: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Structure {
    Common,
    /// With the distance between the places of two queues.
    Notify(u32),
    Device,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Location {
    pub structure: Structure,
    pub bar: u8,
    pub offset: u32,
    pub byte_length: u32,
}

impl Location {
    /// Returns `None` for structures that the driver doesn't use, and for impossible ones.
    pub fn parse(words: [u32; CAPABILITY_WORDS]) -> Option<Self> {
        const LAST_BAR: u8 = 5;
        const LENGTH: u8 = 16;
        const LENGTH_WITH_DISTANCE: u8 = 20;
        let [_, _, length, kind] = words[0].to_le_bytes();
        let [bar, ..] = words[1].to_le_bytes();
        let (structure, smallest) = match kind {
            1 => (Structure::Common, LENGTH),
            2 => (Structure::Notify(words[4]), LENGTH_WITH_DISTANCE),
            4 => (Structure::Device, LENGTH),
            _ => return None,
        };
        let is_possible = length >= smallest && bar <= LAST_BAR;
        is_possible.then_some(Self { structure, bar, offset: words[2], byte_length: words[3] })
    }
}

pub const FEATURE_MAC_ADDRESS: u64 = 1 << 5;
pub const FEATURE_LINK_STATUS: u64 = 1 << 16;
const FEATURE_VERSION_1: u64 = 1 << 32;
/// The device wants addresses as other hardware uses them, which it gets in any case.
const FEATURE_ACCESS_PLATFORM: u64 = 1 << 33;
/// The device needs the memory barriers that other hardware needs, which it gets as well.
const FEATURE_ORDER_PLATFORM: u64 = 1 << 36;

/// The features to accept, or what is missing.
pub fn choose_features(offered: u64) -> Result<u64, &'static str> {
    const REQUIRED: u64 = FEATURE_VERSION_1 | FEATURE_MAC_ADDRESS;
    const WANTED: u64 =
        REQUIRED | FEATURE_LINK_STATUS | FEATURE_ACCESS_PLATFORM | FEATURE_ORDER_PLATFORM;
    if offered & FEATURE_VERSION_1 == 0 {
        Err("a device without version 1")
    } else if offered & FEATURE_MAC_ADDRESS == 0 {
        Err("a card without an address")
    } else {
        Ok(offered & WANTED)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_are_checked() {
        let parse = |length: u32, kind: u32, bar| {
            Location::parse([kind << 24 | length << 16 | 9, bar, 0x3000, 0x1000, 4])
        };
        let location =
            |structure| Some(Location { structure, bar: 4, offset: 0x3000, byte_length: 0x1000 });
        assert_eq!(parse(16, 1, 4), location(Structure::Common));
        assert_eq!(parse(20, 2, 4), location(Structure::Notify(4)));
        assert_eq!(parse(16, 4, 0xffff_ff04), location(Structure::Device));
        for (length, kind, bar) in [(15, 1, 4), (16, 2, 4), (16, 1, 6), (16, 3, 4), (20, 5, 4)] {
            assert_eq!(parse(length, kind, bar), None);
        }
        assert_eq!(Location::parse([u32::MAX; CAPABILITY_WORDS]), None);
    }

    #[test]
    fn only_known_features_are_taken() {
        assert!(choose_features(!FEATURE_VERSION_1).is_err());
        assert!(choose_features(!FEATURE_MAC_ADDRESS).is_err());
        assert_eq!(choose_features(1 << 32 | 1 << 5 | 1), Ok(1 << 32 | 1 << 5));
        assert_eq!(choose_features(u64::MAX), Ok(1 << 5 | 1 << 16 | 0b1_0011 << 32));
    }
}
