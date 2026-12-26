//! Driver for a 16550-compatible UART.

use core::fmt;
use terminal::output::{ERASE_TO_END, NEW_LINE};

/// Access to the eight registers of one UART.
pub trait Registers {
    fn read(&self, offset: u16) -> u8;
    fn write(&self, offset: u16, value: u8);
}

const DATA: u16 = 0;
const INTERRUPT_ENABLE: u16 = 1;
const FIFO_CONTROL: u16 = 2;
const LINE_CONTROL: u16 = 3;
const MODEM_CONTROL: u16 = 4;
const LINE_STATUS: u16 = 5;

/// While `DIVISOR_LATCH` is set, offsets 0 and 1 hold the baud rate divisor.
const DIVISOR_LATCH: u8 = 1 << 7;
const DIVISOR_LOW: u16 = 0;
const DIVISOR_HIGH: u16 = 1;
/// The UART clock allows 115200 baud, so a divisor of 1 selects exactly that.
const DIVISOR_115200: u8 = 1;

const EIGHT_BITS_NO_PARITY_ONE_STOP: u8 = 0b11;
const ENABLE_AND_CLEAR_FIFOS: u8 = 0b111;
const DATA_TERMINAL_READY: u8 = 1 << 0;
const REQUEST_TO_SEND: u8 = 1 << 1;
/// On a PC this connects the UART to the interrupt controller.
const AUXILIARY_OUTPUT_2: u8 = 1 << 3;
const LOOPBACK: u8 = 1 << 4;

const RECEIVE_INTERRUPT: u8 = 1 << 0;

const DATA_AVAILABLE: u8 = 1 << 0;
const TRANSMIT_BUFFER_EMPTY: u8 = 1 << 5;
const TRANSMITTER_IDLE: u8 = 1 << 6;

const LOOPBACK_PATTERNS: [u8; 2] = [0xae, 0x51];

/// A register read takes about 1 us on hardware and a full 16-byte FIFO drains in 1.4 ms, so a
/// working UART is always ready long before this many reads.
const POLL_LIMIT: u32 = 100_000;

/// No UART answered the loopback check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UartAbsent;

pub struct Uart<R> {
    registers: R,
    /// Set when the transmitter stopped accepting data. Later bytes are then tried once instead
    /// of each waiting for the full limit.
    stalled: bool,
}

impl<R: Registers> Uart<R> {
    /// Sets 115200 8N1 without interrupts, after checking that a UART is there.
    pub fn new(registers: R) -> Result<Self, UartAbsent> {
        // Reconfiguring drops queued bytes, so let earlier output leave first. A stuck
        // transmitter must not prevent initialization, so the outcome doesn't matter.
        let _idle = wait_for_status(&registers, TRANSMITTER_IDLE);

        registers.write(INTERRUPT_ENABLE, 0);
        registers.write(LINE_CONTROL, DIVISOR_LATCH);
        registers.write(DIVISOR_LOW, DIVISOR_115200);
        registers.write(DIVISOR_HIGH, 0);
        registers.write(LINE_CONTROL, EIGHT_BITS_NO_PARITY_ONE_STOP);
        registers.write(MODEM_CONTROL, LOOPBACK);
        registers.write(FIFO_CONTROL, ENABLE_AND_CLEAR_FIFOS);
        for pattern in LOOPBACK_PATTERNS {
            registers.write(DATA, pattern);
            if !wait_for_status(&registers, DATA_AVAILABLE) || registers.read(DATA) != pattern {
                return Err(UartAbsent);
            }
        }
        registers.write(MODEM_CONTROL, DATA_TERMINAL_READY | REQUEST_TO_SEND);
        Ok(Self { registers, stalled: false })
    }

    /// Sends output of the terminal: printable ASCII, tabs, and the bytes in [`terminal::output`].
    pub fn write_terminal(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            match byte {
                NEW_LINE => b"\r\n".iter().for_each(|&byte| self.send(byte)),
                ERASE_TO_END => b"\x1b[K".iter().for_each(|&byte| self.send(byte)),
                _ => self.send(byte),
            }
        }
    }

    /// Sends one byte, or drops it if the transmitter doesn't become ready in time.
    fn send(&mut self, byte: u8) {
        let ready = if self.stalled {
            self.registers.read(LINE_STATUS) & TRANSMIT_BUFFER_EMPTY != 0
        } else {
            wait_for_status(&self.registers, TRANSMIT_BUFFER_EMPTY)
        };
        self.stalled = !ready;
        if ready {
            self.registers.write(DATA, byte);
        }
    }
}

/// Polls until `flag` is set. Returns false when the poll limit is reached.
fn wait_for_status<R: Registers>(registers: &R, flag: u8) -> bool {
    (0..POLL_LIMIT).any(|_| registers.read(LINE_STATUS) & flag != 0)
}

impl<R: Registers> fmt::Write for Uart<R> {
    /// Sends `\n` as `\r\n`, which serial terminals need to return to the first column.
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            if byte == b'\n' {
                self.send(b'\r');
            }
            self.send(byte);
        }
        Ok(())
    }
}

/// The receiving side of a UART that [`Uart::new`] has set up.
pub struct Receiver<R>(R);

impl<R: Registers> Receiver<R> {
    /// Makes the UART raise an interrupt when a byte arrives.
    pub fn new(registers: R) -> Self {
        registers.write(MODEM_CONTROL, DATA_TERMINAL_READY | REQUEST_TO_SEND | AUXILIARY_OUTPUT_2);
        registers.write(INTERRUPT_ENABLE, RECEIVE_INTERRUPT);
        Self(registers)
    }

    pub fn has_input(&self) -> bool {
        /// What a port without a device reads as. A UART never has all of these at once.
        const NO_DEVICE: u8 = 0xff;
        let status = self.0.read(LINE_STATUS);
        status != NO_DEVICE && status & DATA_AVAILABLE != 0
    }

    pub fn receive(&self) -> Option<u8> {
        self.has_input().then(|| self.0.read(DATA))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::fmt::Write;
    use terminal::output::BACK;

    #[derive(Default)]
    struct FakeUart {
        line_control: Cell<u8>,
        modem_control: Cell<u8>,
        divisor: Cell<[u8; 2]>,
        received: RefCell<VecDeque<u8>>,
        sent: RefCell<Vec<u8>>,
        transmitter_stuck: Cell<bool>,
        status_reads: Cell<u32>,
        enabled_interrupts: Cell<u8>,
    }

    impl Registers for &FakeUart {
        fn read(&self, offset: u16) -> u8 {
            match offset {
                DATA => self.received.borrow_mut().pop_front().unwrap_or(0),
                LINE_STATUS => {
                    self.status_reads.set(self.status_reads.get() + 1);
                    let received = u8::from(!self.received.borrow().is_empty());
                    let idle = TRANSMIT_BUFFER_EMPTY | TRANSMITTER_IDLE;
                    received | if self.transmitter_stuck.get() { 0 } else { idle }
                }
                _ => panic!("unexpected read of register {offset}"),
            }
        }

        fn write(&self, offset: u16, value: u8) {
            let latched = self.line_control.get() & DIVISOR_LATCH != 0;
            match offset {
                DIVISOR_LOW | DIVISOR_HIGH if latched => {
                    let mut divisor = self.divisor.get();
                    divisor[offset as usize] = value;
                    self.divisor.set(divisor);
                }
                DATA if self.modem_control.get() & LOOPBACK != 0 => {
                    self.received.borrow_mut().push_back(value);
                }
                DATA => self.sent.borrow_mut().push(value),
                INTERRUPT_ENABLE => self.enabled_interrupts.set(value),
                FIFO_CONTROL => self.received.borrow_mut().clear(),
                LINE_CONTROL => self.line_control.set(value),
                MODEM_CONTROL => self.modem_control.set(value),
                _ => panic!("unexpected write to register {offset}"),
            }
        }
    }

    /// Reads from ports without a device return all ones.
    struct EmptyBus;

    impl Registers for EmptyBus {
        fn read(&self, _offset: u16) -> u8 {
            0xff
        }

        fn write(&self, _offset: u16, _value: u8) {}
    }

    #[test]
    fn initialization_selects_115200_8n1_and_leaves_loopback() {
        let device = FakeUart::default();
        device.received.borrow_mut().push_back(0x33);
        assert!(Uart::new(&device).is_ok());
        assert_eq!(device.divisor.get(), [1, 0]);
        assert_eq!(device.line_control.get(), 0b11);
        assert_eq!(device.modem_control.get(), 0b11);
        assert_eq!(device.enabled_interrupts.get(), 0);
        assert_eq!(*device.sent.borrow(), []);
    }

    #[test]
    fn an_empty_bus_is_reported_as_absent() {
        assert_eq!(Uart::new(EmptyBus).err(), Some(UartAbsent));
    }

    #[test]
    fn received_bytes_come_in_order_and_raise_an_interrupt() {
        let device = FakeUart::default();
        assert!(Uart::new(&device).is_ok());
        let receiver = Receiver::new(&device);
        assert_eq!((device.modem_control.get(), device.enabled_interrupts.get()), (0b1011, 1));
        assert_eq!(receiver.receive(), None);
        device.received.borrow_mut().extend(*b"a\xff");
        assert_eq!([(); 3].map(|()| receiver.receive()), [Some(b'a'), Some(0xff), None]);
    }

    #[test]
    fn a_port_without_a_device_sends_nothing() {
        let receiver = Receiver::new(EmptyBus);
        assert!(!receiver.has_input());
        assert_eq!(receiver.receive(), None);
    }

    #[test]
    fn newlines_are_sent_with_a_carriage_return() {
        let device = FakeUart::default();
        let mut uart = Uart::new(&device).ok().unwrap();
        write!(uart, "a{}\nb", 1).unwrap();
        assert_eq!(*device.sent.borrow(), b"a1\r\nb");
    }

    #[test]
    fn terminal_output_uses_what_every_serial_terminal_knows() {
        let device = FakeUart::default();
        let mut uart = Uart::new(&device).ok().unwrap();
        uart.write_terminal(&[b'a', b'b', BACK, ERASE_TO_END, NEW_LINE]);
        assert_eq!(*device.sent.borrow(), b"ab\x08\x1b[K\r\n");
    }

    #[test]
    fn a_stuck_transmitter_costs_one_full_wait_and_then_recovers() {
        let device = FakeUart::default();
        let mut uart = Uart::new(&device).ok().unwrap();
        device.transmitter_stuck.set(true);
        device.status_reads.set(0);
        uart.write_str("lost").unwrap();
        assert_eq!(device.status_reads.get(), POLL_LIMIT + 3);
        assert_eq!(*device.sent.borrow(), []);

        device.transmitter_stuck.set(false);
        uart.write_str("ok").unwrap();
        assert_eq!(*device.sent.borrow(), b"ok");
    }
}
