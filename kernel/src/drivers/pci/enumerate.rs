//! Finds all PCI functions.

use super::config::{
    ConfigSpace, DEVICES_PER_BUS, FUNCTIONS_PER_DEVICE, FunctionAddress, HEADER_TYPE,
    REVISION_AND_CLASS, SECONDARY_BUS, VENDOR_ID,
};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;
use core::ops::RangeInclusive;

const NO_VENDOR: u16 = 0xffff;
const MULTIPLE_FUNCTIONS: u8 = 1 << 7;
const HEADER_LAYOUT_MASK: u8 = 0x7f;
const BRIDGE_LAYOUT: u8 = 1;
const BUS_COUNT: usize = 256;

/// What a function is, as the values that the PCI specification assigns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Class {
    pub base: u8,
    pub sub: u8,
    pub interface: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FunctionInfo {
    pub address: FunctionAddress,
    pub vendor: u16,
    pub device: u16,
    pub class: Class,
    pub revision: u8,
    /// Which registers the header has. Zero for everything but bridges.
    pub header_layout: u8,
}

impl fmt::Display for FunctionInfo {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { address, vendor, device, class: Class { base, sub, interface }, .. } = self;
        write!(
            formatter,
            "{address} {vendor:04x}:{device:04x} class {base:02x}{sub:02x}{interface:02x}"
        )
    }
}

/// Searches all buses of a segment, because a machine can have several that no bridge leads to. The
/// firmware has numbered the buses. The devices behind a bridge come right after those beside it.
pub fn find_functions(
    space: &dyn ConfigSpace,
    segment: u16,
    buses: &RangeInclusive<u8>,
) -> Vec<FunctionInfo> {
    let mut functions = Vec::new();
    let mut is_found = [false; BUS_COUNT];
    for root in buses.clone() {
        if !is_found[usize::from(root)] {
            is_found[usize::from(root)] = true;
            follow_bridges(space, segment, buses, root, &mut is_found, &mut functions);
        }
    }
    functions
}

/// Adds the functions on a bus and behind its bridges. A bridge that leads to a bus that was visited
/// already, or outside the segment, is a dead end.
fn follow_bridges(
    space: &dyn ConfigSpace,
    segment: u16,
    buses: &RangeInclusive<u8>,
    root: u8,
    is_found: &mut [bool; BUS_COUNT],
    functions: &mut Vec<FunctionInfo>,
) {
    let mut pending = vec![root];
    while let Some(bus) = pending.pop() {
        if !space.open_bus(segment, bus) {
            continue;
        }
        for device in 0..DEVICES_PER_BUS {
            for function in find_device_functions(space, segment, bus, device) {
                functions.push(function);
                if function.header_layout != BRIDGE_LAYOUT {
                    continue;
                }
                let next = space.read_u8(function.address, SECONDARY_BUS);
                if buses.contains(&next) && !is_found[usize::from(next)] {
                    is_found[usize::from(next)] = true;
                    pending.push(next);
                }
            }
        }
    }
}

fn find_device_functions(
    space: &dyn ConfigSpace,
    segment: u16,
    bus: u8,
    device: u8,
) -> impl Iterator<Item = FunctionInfo> {
    let address = move |function| FunctionAddress { segment, bus, device, function };
    let first = read_function(space, address(0));
    let has_more =
        first.is_some() && space.read_u8(address(0), HEADER_TYPE) & MULTIPLE_FUNCTIONS != 0;
    let count = if has_more { FUNCTIONS_PER_DEVICE } else { 1 };
    let others = (1..count).filter_map(move |function| read_function(space, address(function)));
    first.into_iter().chain(others)
}

fn read_function(space: &dyn ConfigSpace, address: FunctionAddress) -> Option<FunctionInfo> {
    let vendor = space.read_u16(address, VENDOR_ID);
    if vendor == NO_VENDOR {
        return None;
    }
    let [revision, interface, sub, base] =
        space.read_u32(address, REVISION_AND_CLASS).to_le_bytes();
    Some(FunctionInfo {
        address,
        vendor,
        device: space.read_u16(address, VENDOR_ID + 2),
        class: Class { base, sub, interface },
        revision,
        header_layout: space.read_u8(address, HEADER_TYPE) & HEADER_LAYOUT_MASK,
    })
}

#[cfg(test)]
mod tests {
    use super::super::config::fake::{FakeConfigSpace, FakeFunction, at};
    use super::*;

    const DISK: [u8; 3] = [1, 8, 2];

    fn bridge(secondary: u8) -> FakeFunction {
        let mut bridge = FakeFunction::new(0x1b36, 0x0c, [6, 4, 0], BRIDGE_LAYOUT);
        bridge.put(SECONDARY_BUS, &[secondary]);
        bridge
    }

    fn addresses(space: &FakeConfigSpace, buses: RangeInclusive<u8>) -> Vec<FunctionAddress> {
        let functions = find_functions(space, 0, &buses);
        let mut addresses: Vec<_> = functions.iter().map(|function| function.address).collect();
        addresses.sort_unstable();
        addresses
    }

    #[test]
    fn functions_behind_nested_bridges_are_found() {
        let space = FakeConfigSpace::default();
        space.add(at(0, 0, 0), FakeFunction::new(1, 2, [6, 0, 0], 0));
        space.add(at(0, 5, 0), bridge(3));
        space.add(at(3, 31, 0), bridge(4));
        space.add(at(4, 0, 0), FakeFunction::new(3, 4, DISK, 0));
        assert_eq!(
            addresses(&space, 0..=255),
            [at(0, 0, 0), at(0, 5, 0), at(3, 31, 0), at(4, 0, 0)]
        );
        assert_eq!(addresses(&space, 0..=3), [at(0, 0, 0), at(0, 5, 0), at(3, 31, 0)]);
        let disk = find_functions(&space, 0, &(4..=4))[0];
        assert_eq!((disk.vendor, disk.device), (3, 4));
        assert_eq!(disk.class, Class { base: 1, sub: 8, interface: 2 });
        assert_eq!(disk.to_string(), "0000:04:00.0 0003:0004 class 010802");
    }

    #[test]
    fn buses_that_no_bridge_leads_to_are_searched_once() {
        let space = FakeConfigSpace::default();
        space.add(at(0, 0, 0), FakeFunction::new(1, 2, [6, 0, 0], 0));
        space.add(at(0x80, 1, 0), bridge(0x81));
        space.add(at(0x81, 0, 0), FakeFunction::new(3, 4, DISK, 0));
        let expected = [at(0, 0, 0), at(0x80, 1, 0), at(0x81, 0, 0)];
        assert_eq!(addresses(&space, 0..=255), expected);
    }

    #[test]
    fn functions_above_zero_need_the_flag_in_function_zero() {
        let space = FakeConfigSpace::default();
        space.add(at(0, 1, 0), FakeFunction::new(1, 1, DISK, 0x80));
        space.add(at(0, 1, 7), FakeFunction::new(1, 1, DISK, 0));
        space.add(at(0, 2, 0), FakeFunction::new(1, 1, DISK, 0));
        // An old device that answers for all functions.
        space.add(at(0, 2, 1), FakeFunction::new(1, 1, DISK, 0));
        space.add(at(0, 3, 1), FakeFunction::new(1, 1, DISK, 0));
        assert_eq!(addresses(&space, 0..=0), [at(0, 1, 0), at(0, 1, 7), at(0, 2, 0)]);
    }

    #[test]
    fn bridges_that_lead_in_circles_end_the_search() {
        let mut space = FakeConfigSpace::default();
        space.add(at(0, 0, 0), bridge(0));
        space.add(at(0, 1, 0), bridge(1));
        space.add(at(0, 2, 0), bridge(1));
        space.add(at(1, 0, 0), bridge(0));
        space.add(at(0, 3, 0), bridge(9));
        space.add(at(9, 0, 0), bridge(8));
        space.closed_buses.insert(9);
        let expected = [at(0, 0, 0), at(0, 1, 0), at(0, 2, 0), at(0, 3, 0), at(1, 0, 0)];
        assert_eq!(addresses(&space, 0..=255), expected);
    }
}
