//! The keyboard and the mouse behind the PS/2 controller, which most laptops have built in.

pub mod controller;
pub mod mouse;
pub mod requests;
pub mod scan_codes;

#[cfg(target_os = "none")]
pub use driver::init;

#[cfg(target_os = "none")]
mod driver {
    use super::controller::{Controller, Input, Interrupts, Ports};
    use super::mouse::Mouse;
    use super::requests::{Next, Requests};
    use super::scan_codes::{Decoder, Input as KeyInput};
    use crate::acpi_tables::LegacyInterrupt;
    use crate::drivers::error::DriverError;
    use crate::drivers::input::{self, Keyboard, Lights};
    use crate::drivers::legacy_interrupts::route_legacy_interrupt;
    use crate::drivers::wait::wait_for;
    use crate::interrupts::InterruptLine;
    use crate::log::{self, Level};
    use crate::time::{self, Instant};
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
    /// So many times that many bytes in a row come from no mouse that works.
    const MOST_FULL_ROUNDS: usize = 2;

    const SET_LIGHTS: u8 = 0xed;
    const ENABLE_SCANNING: u8 = 0xf4;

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
    /// wrong. The interrupts are those of the keyboard and the mouse. Must be called once, by a thread
    /// that holds no lock.
    pub fn init(interrupts: [LegacyInterrupt; 2]) {
        if let Err(error) = attach(interrupts) {
            warning!("PS/2 controller: {error}");
        }
    }

    fn attach(interrupts: [LegacyInterrupt; 2]) -> Result<(), DriverError> {
        let line = InterruptLine::allocate().ok_or(DriverError::NoInterruptLine)?;
        let [keyboard, mouse] = interrupts.map(|interrupt| {
            !interrupt.is_level_triggered
                && route_legacy_interrupt(interrupt.input, interrupt.polarity, line).is_ok()
        });
        let routed = Interrupts { keyboard, mouse };
        let controller = Controller::new(ControllerPorts);
        let Some(findings) = controller.start(routed) else {
            log::write_to_serial(Level::Info, format_args!("no PS/2 controller"));
            return Ok(());
        };
        log::write_to_serial(Level::Info, format_args!("PS/2: {findings:?}, {routed:?}"));
        let keyboard = Keyboard::attach().ok_or(DriverError::Unsupported("so many keyboards"))?;
        let mouse = if findings.has_mouse_port { MouseSide::attach() } else { None };
        if findings.has_mouse_port && mouse.is_none() {
            controller.disable_second_port();
        }
        let is_polled = !routed.keyboard || mouse.is_some() && !routed.mouse;
        let devices = Devices {
            controller,
            line,
            is_polled,
            keyboard: KeyboardSide {
                input: keyboard,
                decoder: Decoder::default(),
                requests: Requests::new(),
                shown: None,
            },
            mouse,
        };
        input::watch_lights(line);
        // Those that are plugged in later work as well.
        task::spawn("PS/2", move || devices.run())?;
        if findings.has_keyboard() {
            info!("PS/2 keyboard");
        }
        Ok(())
    }

    struct Devices {
        controller: Controller<ControllerPorts>,
        line: &'static InterruptLine,
        /// Not all interrupts arrive.
        is_polled: bool,
        keyboard: KeyboardSide,
        /// `None` without a second port, or after the mouse has turned out to be broken.
        mouse: Option<MouseSide>,
    }

    struct KeyboardSide {
        input: Keyboard,
        decoder: Decoder,
        requests: Requests,
        /// What the keyboard was last told to show.
        shown: Option<Lights>,
    }

    struct MouseSide {
        input: input::Mouse,
        protocol: Mouse,
        was_reporting: bool,
        full_rounds: usize,
    }

    impl Devices {
        fn run(mut self) {
            loop {
                let is_empty = self.take_all();
                self.send_requests();
                if !is_empty {
                    task::sleep(POLL_INTERVAL);
                    continue;
                }
                // The interrupt is an edge when the buffer fills, so it must be empty before the wait.
                let has_seen_interrupt = !self.is_polled && self.line.count() > 0;
                let timeout = if has_seen_interrupt { LONGEST_WAIT } else { POLL_INTERVAL };
                let shown = self.keyboard.shown;
                self.line.wait_until(timeout, || {
                    self.controller.has_input() || shown != Some(input::lights())
                });
            }
        }

        /// Returns false if there is still more to read.
        fn take_all(&mut self) -> bool {
            let mut mouse_bytes = 0;
            for _ in 0..MOST_BYTES_IN_A_ROW {
                match self.controller.take_input() {
                    Some(Input::Keyboard(byte)) => self.keyboard.take(byte),
                    Some(Input::Mouse(byte)) => {
                        mouse_bytes += 1;
                        if let Some(mouse) = &mut self.mouse {
                            mouse.take(byte);
                        }
                    }
                    None => return true,
                }
            }
            self.stop_flooding_mouse(mouse_bytes == MOST_BYTES_IN_A_ROW);
            false
        }

        fn stop_flooding_mouse(&mut self, is_full_round: bool) {
            let Some(mouse) = &mut self.mouse else { return };
            mouse.full_rounds = if is_full_round { mouse.full_rounds + 1 } else { 0 };
            if mouse.full_rounds == MOST_FULL_ROUNDS {
                self.controller.disable_second_port();
                self.mouse = None;
                warning!("PS/2 mouse: turned off, because it never stops sending");
            }
        }

        fn send_requests(&mut self) {
            let now = time::now();
            if let Some(byte) = self.keyboard.next_request(now) {
                self.controller.write_to_keyboard(byte);
            }
            if let Some(mouse) = &mut self.mouse
                && let Some(byte) = mouse.protocol.next_request(now)
            {
                self.controller.write_to_mouse(byte);
            }
        }
    }

    impl KeyboardSide {
        fn take(&mut self, byte: u8) {
            let Err(byte) = self.requests.take(byte, time::now()) else { return };
            match self.decoder.decode(byte) {
                Some(KeyInput::Key { key, is_pressed }) => self.input.set_key(key, is_pressed),
                Some(KeyInput::EventsLost) => self.input.release_all(),
                None => {}
            }
        }

        fn next_request(&mut self, now: Instant) -> Option<u8> {
            let lights = input::lights();
            if self.requests.is_idle() && self.shown != Some(lights) {
                self.shown = Some(lights);
                self.requests.restart_with(&[SET_LIGHTS, light_bits(lights)]);
            }
            match self.requests.next(now) {
                Next::Send(byte) => Some(byte),
                // It may wait for the rest of the request, and take no key as long as it does.
                Next::Failed(byte) if byte != ENABLE_SCANNING => {
                    self.requests.restart_with(&[ENABLE_SCANNING]);
                    None
                }
                Next::Failed(_) | Next::Nothing => None,
            }
        }
    }

    fn light_bits(lights: Lights) -> u8 {
        u8::from(lights.num_lock) << 1 | u8::from(lights.caps_lock) << 2
    }

    impl MouseSide {
        fn attach() -> Option<Self> {
            let input = input::Mouse::attach()?;
            Some(Self { input, protocol: Mouse::new(), was_reporting: false, full_rounds: 0 })
        }

        fn take(&mut self, byte: u8) {
            if let Some(report) = self.protocol.take(byte, time::now()) {
                self.input.report(report);
            }
            let is_reporting = self.protocol.is_reporting();
            if is_reporting && !self.was_reporting {
                info!("PS/2 mouse");
            }
            self.was_reporting = is_reporting;
        }
    }
}
