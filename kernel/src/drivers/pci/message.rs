//! Interrupts that a function raises by writing a message to the local APIC: MSI and MSI-X.
//!
//! Each function gets one message, which its driver uses for everything.

use super::capability::{self, MSI, MSI_X};
use super::config::{ConfigSpace, FunctionAddress};
use crate::drivers::registers::Registers;

const CONTROL: u16 = 2;

const MSI_ENABLE: u16 = 1 << 0;
const MSI_MESSAGE_COUNT: u16 = 0b111 << 4;
const MSI_64_BIT: u16 = 1 << 7;
const MSI_MASKING: u16 = 1 << 8;
/// With 64-bit addresses and mask bits.
const MSI_LARGEST_SIZE: u16 = 24;
const MSI_SMALLEST_SIZE: u16 = 10;

const MSI_X_TABLE_SIZE: u16 = 0x7ff;
const MSI_X_MASK_ALL: u16 = 1 << 14;
const MSI_X_ENABLE: u16 = 1 << 15;
const MSI_X_TABLE: u16 = 4;
const MSI_X_SIZE: u16 = 12;
const MSI_X_BAR_MASK: u32 = 0b111;
const MSI_X_ENTRY_SIZE: u64 = 16;
const MSI_X_ENTRY_CONTROL: u64 = 12;
const MSI_X_ENTRY_MASKED: u32 = 1;

/// What the function writes to raise an interrupt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Message {
    pub address: u32,
    pub data: u16,
}

impl Message {
    /// Raises `vector` on the CPU whose local APIC has the id `destination`.
    pub const fn to_local_apic(destination: u8, vector: u8) -> Self {
        const LOCAL_APICS: u32 = 0xfee0_0000;
        const DESTINATION_SHIFT: u32 = 12;
        Self {
            address: LOCAL_APICS | (destination as u32) << DESTINATION_SHIFT,
            data: vector as u16,
        }
    }
}

/// Turns on MSI with one message. Returns false if the function doesn't have it.
pub fn enable_msi(space: &dyn ConfigSpace, function: FunctionAddress, message: Message) -> bool {
    let Some(start) = capability::find(space, function, MSI, MSI_SMALLEST_SIZE) else {
        return false;
    };
    let control = space.read_u16(function, start + CONTROL) & !(MSI_ENABLE | MSI_MESSAGE_COUNT);
    let (data, masks) =
        if control & MSI_64_BIT != 0 { (start + 12, start + 16) } else { (start + 8, start + 12) };
    let has_masks = control & MSI_MASKING != 0;
    if has_masks && start + MSI_LARGEST_SIZE > super::config::COMPATIBLE_SPACE_SIZE {
        return false;
    }
    space.write_u16(function, start + CONTROL, control);
    space.write_u32(function, start + 4, message.address);
    if control & MSI_64_BIT != 0 {
        space.write_u32(function, start + 8, 0);
    }
    space.write_u16(function, data, message.data);
    if has_masks {
        space.write_u32(function, masks, 0);
    }
    space.write_u16(function, start + CONTROL, control | MSI_ENABLE);
    true
}

/// Where a function has its MSI-X table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MessageTable {
    capability: u16,
    pub bar: u8,
    pub offset: u64,
    pub byte_length: u64,
}

pub fn find_message_table(
    space: &dyn ConfigSpace,
    function: FunctionAddress,
) -> Option<MessageTable> {
    let capability = capability::find(space, function, MSI_X, MSI_X_SIZE)?;
    let count = u64::from(space.read_u16(function, capability + CONTROL) & MSI_X_TABLE_SIZE) + 1;
    let table = space.read_u32(function, capability + MSI_X_TABLE);
    Some(MessageTable {
        capability,
        bar: (table & MSI_X_BAR_MASK) as u8,
        offset: u64::from(table & !MSI_X_BAR_MASK),
        byte_length: count * MSI_X_ENTRY_SIZE,
    })
}

/// Turns on MSI-X with the first entry of the table. The others stay masked. `registers` must be the
/// table, and the function must decode memory accesses.
pub fn enable_msi_x(
    space: &dyn ConfigSpace,
    function: FunctionAddress,
    table: &MessageTable,
    registers: &dyn Registers,
    message: Message,
) {
    let control = space.read_u16(function, table.capability + CONTROL);
    // Some functions accept writes to the table only while MSI-X is on.
    let masked = control | MSI_X_ENABLE | MSI_X_MASK_ALL;
    space.write_u16(function, table.capability + CONTROL, masked);
    for entry in 0..table.byte_length / MSI_X_ENTRY_SIZE {
        let control = entry * MSI_X_ENTRY_SIZE + MSI_X_ENTRY_CONTROL;
        registers.write_u32(control, registers.read_u32(control) | MSI_X_ENTRY_MASKED);
    }
    registers.write_u32(0, message.address);
    registers.write_u32(4, 0);
    registers.write_u32(8, message.data.into());
    registers.write_u32(MSI_X_ENTRY_CONTROL, 0);
    // Makes sure that the table is written before the function uses it.
    registers.read_u32(MSI_X_ENTRY_CONTROL);
    space.write_u16(function, table.capability + CONTROL, masked & !MSI_X_MASK_ALL);
}

/// Turns off both kinds.
pub fn disable(space: &dyn ConfigSpace, function: FunctionAddress) {
    for (id, size, enable) in
        [(MSI, MSI_SMALLEST_SIZE, MSI_ENABLE), (MSI_X, MSI_X_SIZE, MSI_X_ENABLE)]
    {
        if let Some(start) = capability::find(space, function, id, size) {
            let control = space.read_u16(function, start + CONTROL);
            space.write_u16(function, start + CONTROL, control & !enable);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::config::fake::{FakeConfigSpace, FakeFunction, at};
    use super::super::config::{FIRST_CAPABILITY, STATUS};
    use super::*;
    use crate::drivers::registers::fake::FakeRegisters;

    const START: u16 = 0x50;
    const MESSAGE: Message = Message::to_local_apic(3, 0x45);

    fn space_with(id: u8, control: u16, rest: &[u8]) -> FakeConfigSpace {
        let space = FakeConfigSpace::default();
        let mut function = FakeFunction::new(1, 1, [2, 0, 0], 0);
        function.put(STATUS, &[0x10]);
        function.put(FIRST_CAPABILITY, &[START as u8]);
        function.put(START, &[id, 0]);
        function.put(START + CONTROL, &control.to_le_bytes());
        function.put(START + 4, rest);
        function.allow(START + CONTROL, &[0x71, 0xc0]);
        if id == MSI {
            function.allow(START + 4, &[0xff; 20]);
        }
        space.add(at(0, 0, 0), function);
        space
    }

    fn words(space: &FakeConfigSpace) -> [u32; 6] {
        core::array::from_fn(|index| space.read_u32(at(0, 0, 0), START + 4 * index as u16))
    }

    #[test]
    fn a_message_goes_to_one_cpu() {
        assert_eq!(MESSAGE, Message { address: 0xfee0_3000, data: 0x45 });
    }

    #[test]
    fn msi_is_set_up_in_each_layout() {
        // The firmware left it on, with two messages.
        let old = [0xaa; 20];
        let small = space_with(MSI, 0x0011, &old);
        assert!(enable_msi(&small, at(0, 0, 0), MESSAGE));
        assert_eq!(words(&small)[..3], [0x0001_0005, 0xfee0_3000, 0xaaaa_0045]);
        assert_eq!(words(&small)[3], 0xaaaa_aaaa);

        let large = space_with(MSI, 0x0180, &old);
        assert!(enable_msi(&large, at(0, 0, 0), MESSAGE));
        assert_eq!(words(&large)[..5], [0x0181_0005, 0xfee0_3000, 0, 0xaaaa_0045, 0]);
        disable(&large, at(0, 0, 0));
        assert_eq!(words(&large)[0], 0x0180_0005);

        assert!(!enable_msi(&space_with(MSI_X, 0, &[]), at(0, 0, 0), MESSAGE));
    }

    #[test]
    fn msi_x_uses_the_first_entry_and_masks_the_rest() {
        let space = space_with(MSI_X, 2, &0x2003_u32.to_le_bytes());
        let table = find_message_table(&space, at(0, 0, 0)).unwrap();
        assert_eq!((table.bar, table.offset, table.byte_length), (3, 0x2000, 48));
        let registers = FakeRegisters::new(48);
        enable_msi_x(&space, at(0, 0, 0), &table, &registers, MESSAGE);
        let words: Vec<u32> = (0..12).map(|index| registers.read_u32(4 * index)).collect();
        assert_eq!(words, [0xfee0_3000, 0, 0x45, 0, 0, 0, 0, 1, 0, 0, 0, 1]);
        assert_eq!(space.read_u16(at(0, 0, 0), START + CONTROL), MSI_X_ENABLE | 2);
    }
}
