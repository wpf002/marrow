//! The keyboard behind the PS/2 controller, which most laptops have built in.

pub mod controller;
pub mod scan_codes;

#[cfg(target_os = "none")]
pub use driver::init;

#[cfg(target_os = "none")]
mod driver {
    use super::controller::{Controller, Ports};
    use super::scan_codes::{Decoder, Input};
    use crate::acpi_tables::LegacyInterrupt;
    use crate::drivers::error::DriverError;
    use crate::drivers::input::Keyboard;
    use crate::drivers::legacy_interrupts::route_legacy_interrupt;
    use crate::drivers::wait::wait_for;
    use crate::interrupts::InterruptLine;
    use crate::log::{self, Level};
    use crate::{arch, info, task, warning};
    use core::time::Duration;

    const DATA_PORT: u16 = 0x60;
    /// Reads as the status and takes commands.
    const COMMAND_PORT: u16 = 0x64;

    /// How often the controller is polled as long as no interrupt has shown that they arrive.
    const POLL_INTERVAL: Duration = Duration::from_millis(10);
    /// Limits the harm if an interrupt gets lost later.
    const LONGEST_WAIT: Duration = Duration::from_millis(100);
    /// A controller that has more is broken, and must leave time for other threads.
    const MOST_BYTES_IN_A_ROW: usize = 256;

    /// Only this module uses the ports, and only one thread at a time: first the one that calls
    /// [`init`], then the driver's.
    struct ControllerPorts;

    impl Ports for ControllerPorts {
        fn read_status(&self) -> u8 {
            // SAFETY: reading the status has no side effect.
            unsafe { arch::read_port(COMMAND_PORT) }
        }

        fn read_data(&self) -> u8 {
            // SAFETY: takes a byte from the controller, which only this driver uses.
            unsafe { arch::read_port(DATA_PORT) }
        }

        fn write_command(&self, value: u8) {
            // SAFETY: the driver sends no command that resets the machine, and the controller
            // doesn't access memory.
            unsafe { arch::write_port(COMMAND_PORT, value) }
        }

        fn write_data(&self, value: u8) {
            // SAFETY: as for commands. Those before it decide what the byte does.
            unsafe { arch::write_port(DATA_PORT, value) }
        }

        fn wait_for(&self, timeout: Duration, condition: &mut dyn FnMut() -> bool) -> bool {
            wait_for(timeout, condition)
        }
    }

    /// Looks for a controller also if the firmware says that there is none, because that is often
    /// wrong. Must be called once, by a thread that holds no lock.
    pub fn init(interrupt: LegacyInterrupt) {
        if let Err(error) = attach(interrupt) {
            warning!("PS/2 keyboard: {error}");
        }
    }

    fn attach(interrupt: LegacyInterrupt) -> Result<(), DriverError> {
        let line = InterruptLine::allocate().ok_or(DriverError::NoInterruptLine)?;
        let is_routed = !interrupt.is_level_triggered
            && route_legacy_interrupt(interrupt.input, interrupt.polarity, line).is_ok();
        let controller = Controller::new(ControllerPorts);
        let Some(findings) = controller.start(is_routed) else {
            log::write_to_serial(Level::Info, format_args!("no PS/2 controller"));
            return Ok(());
        };
        log::write_to_serial(Level::Info, format_args!("PS/2: {findings:?}, routed {is_routed}"));
        let keyboard = Keyboard::attach().ok_or(DriverError::Unsupported("so many keyboards"))?;
        // One that is plugged in later works as well.
        task::spawn("PS/2 keyboard", move || run(&controller, line, &keyboard))?;
        if findings.has_keyboard() {
            info!("PS/2 keyboard");
        }
        Ok(())
    }

    fn run(controller: &Controller<ControllerPorts>, line: &InterruptLine, keyboard: &Keyboard) {
        let mut decoder = Decoder::default();
        loop {
            // The interrupt is an edge when the buffer fills, so it must be empty before the wait.
            let is_empty = (0..MOST_BYTES_IN_A_ROW).any(|_| match controller.take_byte() {
                Some(byte) => {
                    handle(byte.and_then(|byte| decoder.decode(byte)), keyboard);
                    false
                }
                None => true,
            });
            if !is_empty {
                task::sleep(POLL_INTERVAL);
            }
            let timeout = if line.count() == 0 { POLL_INTERVAL } else { LONGEST_WAIT };
            line.wait_until(timeout, || controller.has_input());
        }
    }

    fn handle(input: Option<Input>, keyboard: &Keyboard) {
        match input {
            Some(Input::Key { key, is_pressed }) => keyboard.set_key(key, is_pressed),
            Some(Input::EventsLost) => keyboard.release_all(),
            None => {}
        }
    }
}
