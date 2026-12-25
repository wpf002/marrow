//! The list of a function's optional features.

use super::config::{
    COMPATIBLE_SPACE_SIZE, ConfigSpace, FIRST_CAPABILITY, FunctionAddress, STATUS,
};

pub const POWER_MANAGEMENT: u8 = 0x01;
pub const MSI: u8 = 0x05;
pub const VENDOR_SPECIFIC: u8 = 0x09;
pub const PCI_EXPRESS: u8 = 0x10;
pub const MSI_X: u8 = 0x11;

const STATUS_HAS_CAPABILITIES: u16 = 1 << 4;
const HEADER_SIZE: u16 = 0x40;
/// The list can't have more entries of the smallest size.
const MOST_CAPABILITIES: usize = ((COMPATIBLE_SPACE_SIZE - HEADER_SIZE) / 4) as usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capability {
    pub id: u8,
    /// Where it starts in configuration space.
    pub offset: u16,
}

/// Ends at an invalid pointer, and after as many entries as there is room for.
pub fn capabilities(
    space: &dyn ConfigSpace,
    function: FunctionAddress,
) -> impl Iterator<Item = Capability> {
    let has_list = space.read_u16(function, STATUS) & STATUS_HAS_CAPABILITIES != 0;
    let mut pointer = if has_list { space.read_u8(function, FIRST_CAPABILITY) } else { 0 };
    core::iter::from_fn(move || {
        // The specification reserves the two lowest bits.
        let offset = u16::from(pointer & !0b11);
        if offset < HEADER_SIZE {
            return None;
        }
        let [id, next] = space.read_u16(function, offset).to_le_bytes();
        pointer = next;
        Some(Capability { id, offset })
    })
    .take(MOST_CAPABILITIES)
}

/// The first one of a kind. `byte_length` is what the caller will access, and one that doesn't fit is
/// left out.
pub fn find(
    space: &dyn ConfigSpace,
    function: FunctionAddress,
    id: u8,
    byte_length: u16,
) -> Option<u16> {
    capabilities(space, function)
        .find(|capability| capability.id == id)
        .map(|capability| capability.offset)
        .filter(|offset| offset + byte_length <= COMPATIBLE_SPACE_SIZE)
}

#[cfg(test)]
mod tests {
    use super::super::config::fake::{FakeConfigSpace, FakeFunction, at};
    use super::*;

    fn space(status: u8, first: u8, entries: &[(u16, [u8; 2])]) -> FakeConfigSpace {
        let space = FakeConfigSpace::default();
        let mut function = FakeFunction::new(1, 1, [2, 0, 0], 0);
        function.put(STATUS, &[status]);
        function.put(FIRST_CAPABILITY, &[first]);
        for (offset, entry) in entries {
            function.put(*offset, entry);
        }
        space.add(at(0, 0, 0), function);
        space
    }

    fn offsets(space: &FakeConfigSpace) -> Vec<u16> {
        capabilities(space, at(0, 0, 0)).map(|capability| capability.offset).collect()
    }

    #[test]
    fn the_list_is_followed_to_its_end() {
        let entries = [(0x50, [MSI, 0xe3]), (0xe0, [MSI_X, 0xf4]), (0xf4, [MSI_X, 0])];
        let space = space(0x10, 0x50, &entries);
        assert_eq!(offsets(&space), [0x50, 0xe0, 0xf4]);
        assert_eq!(find(&space, at(0, 0, 0), MSI_X, 12), Some(0xe0));
        assert_eq!(find(&space, at(0, 0, 0), MSI_X, 0x20), Some(0xe0));
        assert_eq!(find(&space, at(0, 0, 0), MSI_X, 0x21), None);
        assert_eq!(find(&space, at(0, 0, 0), PCI_EXPRESS, 4), None);
    }

    #[test]
    fn broken_lists_end() {
        assert_eq!(offsets(&space(0, 0x50, &[(0x50, [1, 0])])), []);
        assert_eq!(offsets(&space(0x10, 0x3c, &[(0x3c, [1, 0x50])])), []);
        let circle = space(0x10, 0x50, &[(0x50, [1, 0x60]), (0x60, [2, 0x50])]);
        assert_eq!(offsets(&circle).len(), MOST_CAPABILITIES);
    }
}
