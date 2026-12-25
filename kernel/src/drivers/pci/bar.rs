//! Base address registers, which say where a function's registers are.

use super::config::{COMMAND, COMMAND_IO, COMMAND_MEMORY, ConfigSpace, FIRST_BAR, FunctionAddress};
use core::fmt;

pub const BAR_COUNT: u8 = 6;

const IO_SPACE: u32 = 1;
const TYPE_MASK: u32 = 0b110;
const TYPE_64_BIT: u32 = 0b100;
const MEMORY_FLAGS: u32 = 0xf;

/// A range of physical memory with registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryBar {
    pub address: u64,
    /// A power of two.
    pub byte_length: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarError {
    /// The function has no memory behind this register.
    Missing(u8),
    /// The firmware gave it no address.
    Unassigned(u8),
    Malformed(u8),
}

impl fmt::Display for BarError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(index) => write!(formatter, "BAR {index} has no memory"),
            Self::Unassigned(index) => {
                write!(formatter, "the firmware left BAR {index} unassigned")
            }
            Self::Malformed(index) => write!(formatter, "BAR {index} is malformed"),
        }
    }
}

const fn offset(index: u8) -> u16 {
    FIRST_BAR + 4 * index as u16
}

/// Finds address and size of a BAR with memory. The function doesn't decode any address while its
/// size is measured, so nothing may be using it.
pub fn read_memory_bar(
    space: &dyn ConfigSpace,
    function: FunctionAddress,
    index: u8,
) -> Result<MemoryBar, BarError> {
    if index >= BAR_COUNT {
        return Err(BarError::Malformed(index));
    }
    let low = space.read_u32(function, offset(index));
    if low & IO_SPACE != 0 {
        return Err(BarError::Missing(index));
    }
    let is_64_bit = low & TYPE_MASK == TYPE_64_BIT;
    if is_64_bit && index + 1 == BAR_COUNT {
        return Err(BarError::Malformed(index));
    }

    let command = space.read_u16(function, COMMAND);
    space.write_u16(function, COMMAND, command & !(COMMAND_IO | COMMAND_MEMORY));
    let low_mask = measure(space, function, offset(index)) & !MEMORY_FLAGS;
    let (high, high_mask) = if is_64_bit {
        let high_offset = offset(index + 1);
        (space.read_u32(function, high_offset), measure(space, function, high_offset))
    } else {
        // Such a BAR can't reach further than 4 GiB.
        (0, u32::MAX)
    };
    space.write_u16(function, COMMAND, command);

    let join = |high: u32, low: u32| u64::from(high) << u32::BITS | u64::from(low);
    if low_mask == 0 && (!is_64_bit || high_mask == 0) {
        return Err(BarError::Missing(index));
    }
    let byte_length = join(high_mask, low_mask).wrapping_neg();
    let address = join(high, low & !MEMORY_FLAGS);
    if address == 0 {
        Err(BarError::Unassigned(index))
    } else if !byte_length.is_power_of_two()
        || !address.is_multiple_of(byte_length)
        || address.checked_add(byte_length).is_none()
    {
        Err(BarError::Malformed(index))
    } else {
        Ok(MemoryBar { address, byte_length })
    }
}

/// Returns which bits of a BAR can be changed, and puts back its value.
fn measure(space: &dyn ConfigSpace, function: FunctionAddress, offset: u16) -> u32 {
    let original = space.read_u32(function, offset);
    space.write_u32(function, offset, u32::MAX);
    let mask = space.read_u32(function, offset);
    space.write_u32(function, offset, original);
    mask
}

#[cfg(test)]
mod tests {
    use super::super::config::fake::{FakeConfigSpace, FakeFunction, at};
    use super::*;

    /// Reads the BAR at `index` of a function with these BARs, each a value and the writable bits.
    fn read(index: u8, bars: &[(u32, u32)]) -> Result<MemoryBar, BarError> {
        let space = FakeConfigSpace::default();
        let mut function = FakeFunction::new(1, 1, [2, 0, 0], 0);
        function.put(COMMAND, &[7, 4]);
        for (index, (value, writable)) in (0..).zip(bars) {
            function.put(offset(index), &value.to_le_bytes());
            function.allow(offset(index), &writable.to_le_bytes());
        }
        space.add(at(0, 0, 0), function);
        let result = read_memory_bar(&space, at(0, 0, 0), index);
        for (index, (value, _)) in (0..).zip(bars) {
            assert_eq!(space.read_u32(at(0, 0, 0), offset(index)), *value, "BAR {index} changed");
        }
        assert_eq!(space.read_u16(at(0, 0, 0), COMMAND), 0x407);
        result
    }

    #[test]
    fn both_widths_are_measured() {
        let small = read(0, &[(0xfebc_0000, 0xfffe_0000)]);
        assert_eq!(small, Ok(MemoryBar { address: 0xfebc_0000, byte_length: 0x2_0000 }));
        let large = [(0, 0), (0x0000_000c, 0xffff_c000), (0x38_0000, u32::MAX)];
        let expected = MemoryBar { address: 0x38_0000_0000_0000, byte_length: 0x4000 };
        assert_eq!(read(1, &large), Ok(expected));
        // 8 GiB, so only the upper half has writable bits.
        let huge = read(0, &[(0b1100, 0), (0x40, 0xffff_fffe)]);
        assert_eq!(huge, Ok(MemoryBar { address: 0x40_0000_0000, byte_length: 2 << 32 }));
    }

    #[test]
    fn what_is_not_usable_memory_is_refused() {
        assert_eq!(read(0, &[(0, 0)]), Err(BarError::Missing(0)));
        assert_eq!(read(0, &[(0xe001, 0xffe0)]), Err(BarError::Missing(0)));
        assert_eq!(read(0, &[(4, 0), (0, 0)]), Err(BarError::Missing(0)));
        assert_eq!(read(0, &[(0, 0xffff_f000)]), Err(BarError::Unassigned(0)));
        // A gap in the writable bits.
        assert_eq!(read(0, &[(0x1000_0000, 0xf0ff_0000)]), Err(BarError::Malformed(0)));
        // Not aligned to its size.
        assert_eq!(read(0, &[(0x1000_1000, 0xffff_0000)]), Err(BarError::Malformed(0)));
        let bars = [(0, 0), (0, 0), (0, 0), (0, 0), (0, 0), (0x1000_0004, 0xffff_0000)];
        assert_eq!(read(5, &bars), Err(BarError::Malformed(5)));
        assert_eq!(read(6, &[]), Err(BarError::Malformed(6)));
    }
}
