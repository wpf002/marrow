//! Driver for I/O APICs, which turn the signals of legacy devices into interrupts.

use core::fmt;

/// An I/O APIC has two registers in memory. The first selects what the second one shows.
pub trait Registers {
    fn read(&self, offset: usize) -> u32;
    fn write(&self, offset: usize, value: u32);
}

/// Bytes from the first register to the end of the last.
pub const REGISTERS_SIZE: u64 = 0x20;

const SELECT: usize = 0x00;
const WINDOW: usize = 0x10;

const VERSION: u32 = 0x01;
/// Each input has two registers from here on, the lower half of its entry first.
const FIRST_ENTRY: u32 = 0x10;

const ACTIVE_LOW: u32 = 1 << 13;
const MASKED: u32 = 1 << 16;
const DESTINATION_SHIFT: u32 = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Polarity {
    ActiveHigh,
    ActiveLow,
}

/// No I/O APIC has the input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoSuchInput(pub u32);

impl fmt::Display for NoSuchInput {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "no I/O APIC has interrupt input {}", self.0)
    }
}

pub struct IoApic<R> {
    registers: R,
    /// The number of its first input among those of all I/O APICs.
    first_input: u32,
}

impl<R: Registers> IoApic<R> {
    /// Masks every input, because the firmware may have left some on.
    pub fn new(registers: R, first_input: u32) -> Self {
        let io_apic = Self { registers, first_input };
        for index in 0..io_apic.input_count() {
            io_apic.write_register(FIRST_ENTRY + 2 * index, MASKED);
        }
        io_apic
    }

    pub fn input_count(&self) -> u32 {
        const HIGHEST_INPUT_SHIFT: u32 = 16;
        (self.read_register(VERSION) >> HIGHEST_INPUT_SHIFT & 0xff) + 1
    }

    /// Lets every rising or falling edge of an input raise `vector` on the CPU whose local APIC has
    /// the id `destination`. Returns false if this I/O APIC doesn't have the input.
    pub fn route_edge(&self, input: u32, polarity: Polarity, vector: u8, destination: u8) -> bool {
        let Some(index) =
            input.checked_sub(self.first_input).filter(|index| *index < self.input_count())
        else {
            return false;
        };
        let polarity = match polarity {
            Polarity::ActiveHigh => 0,
            Polarity::ActiveLow => ACTIVE_LOW,
        };
        let entry = FIRST_ENTRY + 2 * index;
        self.write_register(entry, MASKED);
        self.write_register(entry + 1, u32::from(destination) << DESTINATION_SHIFT);
        self.write_register(entry, polarity | u32::from(vector));
        true
    }

    fn read_register(&self, register: u32) -> u32 {
        self.registers.write(SELECT, register);
        self.registers.read(WINDOW)
    }

    fn write_register(&self, register: u32, value: u32) {
        self.registers.write(SELECT, register);
        self.registers.write(WINDOW, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    struct FakeIoApic {
        selected: Cell<u32>,
        entries: RefCell<[u32; 48]>,
    }

    impl Registers for &FakeIoApic {
        fn read(&self, offset: usize) -> u32 {
            assert_eq!(offset, WINDOW);
            match self.selected.get() {
                VERSION => 23 << 16 | 0x20,
                register => self.entries.borrow()[(register - FIRST_ENTRY) as usize],
            }
        }

        fn write(&self, offset: usize, value: u32) {
            match offset {
                SELECT => self.selected.set(value),
                _ => {
                    self.entries.borrow_mut()[(self.selected.get() - FIRST_ENTRY) as usize] = value;
                }
            }
        }
    }

    #[test]
    fn all_inputs_are_masked_and_one_is_routed() {
        let fake = FakeIoApic { selected: Cell::new(0), entries: RefCell::new([0x20; 48]) };
        let io_apic = IoApic::new(&fake, 24);
        assert!(fake.entries.borrow().iter().step_by(2).all(|entry| *entry == MASKED));

        assert!(io_apic.route_edge(25, Polarity::ActiveHigh, 0x41, 3));
        assert_eq!(fake.entries.borrow()[2..4], [0x41, 3 << 24]);
        assert!(io_apic.route_edge(47, Polarity::ActiveLow, 0x42, 0));
        assert_eq!(fake.entries.borrow()[46..], [0x2042, 0]);
    }

    #[test]
    fn inputs_of_other_io_apics_are_refused() {
        let fake = FakeIoApic { selected: Cell::new(0), entries: RefCell::new([0; 48]) };
        let io_apic = IoApic::new(&fake, 24);
        for input in [0, 23, 48, u32::MAX] {
            assert!(!io_apic.route_edge(input, Polarity::ActiveHigh, 0x41, 0), "{input}");
        }
        assert!(fake.entries.borrow().iter().step_by(2).all(|entry| *entry == MASKED));
    }
}
