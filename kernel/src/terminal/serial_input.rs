//! Keys from a terminal at the serial port.

use super::{TerminalId, press};
use crate::drivers::legacy_interrupts::route_legacy_interrupt;
use crate::drivers::serial_interrupt;
use crate::interrupts::InterruptLine;
use crate::log::Com1;
use crate::serial::Receiver;
use crate::{log, task, warning};
use core::time::Duration;
use terminal::Decoder;

/// How often the port is polled if its interrupt can't be used.
const POLL_INTERVAL: Duration = Duration::from_millis(10);
/// Limits the harm if an interrupt gets lost. No sequence of a key has a pause this long.
const LONGEST_WAIT: Duration = Duration::from_millis(100);
/// A port that has more is broken, and must leave time for other threads.
const MOST_BYTES_IN_A_ROW: usize = 256;

/// Does nothing if there is no serial port.
pub fn start() {
    if !log::has_serial() {
        return;
    }
    let line = serial_interrupt().filter(|interrupt| !interrupt.is_level_triggered).and_then(
        |interrupt| {
            let line = InterruptLine::allocate()?;
            route_legacy_interrupt(interrupt.input, interrupt.polarity, line).ok()?;
            Some(line)
        },
    );
    let receiver = Receiver::new(Com1);
    if let Err(error) = task::spawn("serial input", move || run(&receiver, line)) {
        warning!("no input from the serial port: {error}");
    }
}

fn run(receiver: &Receiver<Com1>, line: Option<&InterruptLine>) {
    let mut decoder = Decoder::new();
    loop {
        // The interrupt is an edge when the first byte arrives, so none must be left before the wait.
        let is_empty = (0..MOST_BYTES_IN_A_ROW).any(|_| match receiver.receive() {
            Some(byte) => {
                decoder.decode(byte).into_iter().for_each(|key| press(TerminalId::MACHINE, key));
                false
            }
            None => true,
        });
        if !is_empty {
            task::sleep(POLL_INTERVAL);
            continue;
        }
        let has_input = match line {
            Some(line) => line.wait_until(LONGEST_WAIT, || receiver.has_input()),
            None => {
                task::sleep(POLL_INTERVAL);
                receiver.has_input()
            }
        };
        if !has_input && line.is_some() {
            decoder.end_sequence();
        }
    }
}
