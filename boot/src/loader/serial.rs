//! Polled output on COM1. It keeps working after the firmware console is gone.

use core::arch::asm;
use core::fmt;
use core::sync::atomic::{AtomicBool, Ordering};

const COM1: u16 = 0x3f8;
const DATA: u16 = COM1;
const INTERRUPT_ENABLE: u16 = COM1 + 1;
const FIFO_CONTROL: u16 = COM1 + 2;
const LINE_CONTROL: u16 = COM1 + 3;
const MODEM_CONTROL: u16 = COM1 + 4;
const LINE_STATUS: u16 = COM1 + 5;

const DIVISOR_LATCH: u8 = 0x80;
const EIGHT_DATA_BITS_NO_PARITY_ONE_STOP: u8 = 0x03;
/// The UART clock allows 115200 baud at divisor 1.
const DIVISOR_115200: u16 = 1;
const ENABLE_AND_CLEAR_FIFOS: u8 = 0x07;
const READY_AND_REQUEST_TO_SEND: u8 = 0x03;
const HOLDING_REGISTER_EMPTY: u8 = 0x20;
const TRANSMITTER_IDLE: u8 = 0x40;
/// What a read returns when no device answers at the port.
const FLOATING_BUS: u8 = 0xff;

/// A port read takes about 1 us on hardware and a full FIFO drains in 1.4 ms, so running out of
/// polls means the UART is broken.
const MAX_STATUS_POLLS: u32 = 100_000;

/// Cleared for good once the UART is found missing or stuck, so that one timeout is the most a
/// broken port can cost.
static IS_WORKING: AtomicBool = AtomicBool::new(false);

pub fn init() {
    if read_port(LINE_STATUS) == FLOATING_BUS {
        return;
    }
    let [divisor_low, divisor_high] = DIVISOR_115200.to_le_bytes();
    write_port(INTERRUPT_ENABLE, 0);
    write_port(LINE_CONTROL, DIVISOR_LATCH);
    write_port(DATA, divisor_low);
    write_port(INTERRUPT_ENABLE, divisor_high);
    write_port(LINE_CONTROL, EIGHT_DATA_BITS_NO_PARITY_ONE_STOP);
    write_port(FIFO_CONTROL, ENABLE_AND_CLEAR_FIFOS);
    write_port(MODEM_CONTROL, READY_AND_REQUEST_TO_SEND);
    IS_WORKING.store(true, Ordering::Relaxed);
}

/// Waits until the last byte has left the UART, because the kernel resets the FIFOs.
pub fn flush() {
    wait_for(TRANSMITTER_IDLE);
}

/// Returns false if the UART is missing or didn't reach `status` in time.
fn wait_for(status: u8) -> bool {
    if !IS_WORKING.load(Ordering::Relaxed) {
        return false;
    }
    let is_ready = (0..MAX_STATUS_POLLS).any(|_| read_port(LINE_STATUS) & status != 0);
    if !is_ready {
        IS_WORKING.store(false, Ordering::Relaxed);
    }
    is_ready
}

fn write_byte(byte: u8) {
    if wait_for(HOLDING_REGISTER_EMPTY) {
        write_port(DATA, byte);
    }
}

pub struct Serial;

impl fmt::Write for Serial {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            if byte == b'\n' {
                write_byte(b'\r');
            }
            write_byte(byte);
        }
        Ok(())
    }
}

/// Writes one `[loader] ` line to COM1. Takes the same arguments as `format!`.
macro_rules! log {
    ($($arguments:tt)*) => {
        $crate::loader::serial::write_line(format_args!($($arguments)*))
    };
}
pub(crate) use log;

pub fn write_line(message: fmt::Arguments) {
    use fmt::Write;
    if writeln!(Serial, "[loader] {message}").is_err() {
        // Serial itself never fails, so a Display implementation did.
        write_byte(b'\n');
    }
}

/// `port` must be one of the COM1 registers above.
fn read_port(port: u16) -> u8 {
    let value;
    // SAFETY: COM1 registers have no effect on memory, and the loader runs in ring 0.
    unsafe {
        asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags));
    }
    value
}

/// `port` must be one of the COM1 registers above.
fn write_port(port: u16, value: u8) {
    // SAFETY: COM1 registers have no effect on memory, and the loader runs in ring 0.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
    }
}
