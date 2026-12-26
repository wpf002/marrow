//! Brings up the keyboard controller (8042), the keyboard behind its first port, and the second port,
//! where a mouse can be.
//!
//! In laptops the embedded controller plays both, and often not completely. So only an answer to the
//! first question is required. Any later step that fails is noted, and the next one follows.
//!
//! The controller translates to scan code set 1. That is how firmware and other systems leave it, so
//! it is what embedded controllers are tested with. The keyboard isn't asked to change its set,
//! because set 2 is its default after a reset.

use core::time::Duration;

const STATUS_OUTPUT_FULL: u8 = 1 << 0;
const STATUS_INPUT_FULL: u8 = 1 << 1;
/// The byte in the output buffer comes from the second port.
const STATUS_FROM_SECOND_PORT: u8 = 1 << 5;
/// What a port without a device behind it reads as.
const ABSENT: u8 = 0xff;

const READ_CONFIGURATION: u8 = 0x20;
const WRITE_CONFIGURATION: u8 = 0x60;
const DISABLE_SECOND_PORT: u8 = 0xa7;
const ENABLE_SECOND_PORT: u8 = 0xa8;
const TEST_CONTROLLER: u8 = 0xaa;
const TEST_FIRST_PORT: u8 = 0xab;
const DISABLE_FIRST_PORT: u8 = 0xad;
const ENABLE_FIRST_PORT: u8 = 0xae;
/// The next byte goes to the device behind the second port.
const TO_SECOND_PORT: u8 = 0xd4;
const CONTROLLER_PASSED: u8 = 0x55;
const PORT_PASSED: u8 = 0x00;

const FIRST_PORT_INTERRUPT: u8 = 1 << 0;
const SECOND_PORT_INTERRUPT: u8 = 1 << 1;
const FIRST_PORT_DISABLED: u8 = 1 << 4;
const SECOND_PORT_DISABLED: u8 = 1 << 5;
const TRANSLATION: u8 = 1 << 6;

const ENABLE_SCANNING: u8 = 0xf4;
const SET_DEFAULTS: u8 = 0xf6;
const RESET_KEYBOARD: u8 = 0xff;
const ACKNOWLEDGED: u8 = 0xfa;
const SEND_AGAIN: u8 = 0xfe;
const KEYBOARD_PASSED: u8 = 0xaa;
const KEYBOARD_FAILED: [u8; 2] = [0xfc, 0xfd];

const ANSWER_TIME: Duration = Duration::from_millis(200);
const SELF_TEST_TIME: Duration = Duration::from_millis(500);
/// The specification allows a keyboard 750 ms for its self test after power on.
const KEYBOARD_TEST_TIME: Duration = Duration::from_secs(1);
/// How long the next byte can take to follow one that was read.
const NEXT_BYTE_TIME: Duration = Duration::from_millis(1);

const SELF_TEST_TRIES: usize = 2;
const COMMAND_TRIES: usize = 3;
/// More than any controller and keyboard have buffered.
const MOST_LEFT_BYTES: usize = 64;

pub trait Ports {
    fn read_status(&self) -> u8;
    fn read_data(&self) -> u8;
    fn write_command(&self, value: u8);
    fn write_data(&self, value: u8);
    /// Polls `condition` until it holds or `timeout` has passed. Returns its last result.
    fn wait_for(&self, timeout: Duration, condition: &mut dyn FnMut() -> bool) -> bool;
}

/// Which steps worked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Findings {
    pub controller_passed: bool,
    pub port_passed: bool,
    pub is_translating: bool,
    pub keyboard_passed: bool,
    pub is_scanning: bool,
    /// Says nothing about a mouse behind it.
    pub has_mouse_port: bool,
}

impl Findings {
    pub fn has_keyboard(&self) -> bool {
        self.keyboard_passed || self.is_scanning
    }
}

/// Which ports may raise interrupts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interrupts {
    pub keyboard: bool,
    pub mouse: bool,
}

/// A byte from the device behind the first or the second port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Keyboard(u8),
    Mouse(u8),
}

pub struct Controller<P> {
    ports: P,
}

impl<P: Ports> Controller<P> {
    pub fn new(ports: P) -> Self {
        Self { ports }
    }

    /// Returns `None` if there is no controller. The second port is on afterwards if there is one.
    /// The mouse behind it hasn't been told anything.
    pub fn start(&self, interrupts: Interrupts) -> Option<Findings> {
        if self.ports.read_status() == ABSENT {
            return None;
        }
        self.disable_ports();
        let found = self.ask(READ_CONFIGURATION, ANSWER_TIME)?;
        let configuration = found & !(FIRST_PORT_INTERRUPT | SECOND_PORT_INTERRUPT)
            | SECOND_PORT_DISABLED
            | TRANSLATION;
        self.configure(configuration | FIRST_PORT_DISABLED);
        let controller_passed = (0..SELF_TEST_TRIES)
            .any(|_| self.ask(TEST_CONTROLLER, SELF_TEST_TIME) == Some(CONTROLLER_PASSED));
        // The test may have reset the configuration and enabled the ports.
        self.disable_ports();
        self.configure(configuration | FIRST_PORT_DISABLED);
        let is_translating = self
            .ask(READ_CONFIGURATION, ANSWER_TIME)
            .is_some_and(|configuration| configuration & TRANSLATION != 0);
        let port_passed = self.ask(TEST_FIRST_PORT, ANSWER_TIME) == Some(PORT_PASSED);

        self.command(ENABLE_FIRST_PORT);
        let configuration = configuration & !FIRST_PORT_DISABLED;
        self.configure(configuration);
        self.discard_input();
        let keyboard_passed = self.reset_keyboard();
        if !keyboard_passed {
            self.send_to_keyboard(SET_DEFAULTS, ANSWER_TIME);
        }
        let is_scanning = self.send_to_keyboard(ENABLE_SCANNING, ANSWER_TIME);
        let has_mouse_port = self.enable_second_port();
        let mut final_configuration = configuration;
        if interrupts.keyboard {
            final_configuration |= FIRST_PORT_INTERRUPT;
        }
        if has_mouse_port {
            final_configuration &= !SECOND_PORT_DISABLED;
            if interrupts.mouse {
                final_configuration |= SECOND_PORT_INTERRUPT;
            }
        }
        self.configure(final_configuration);
        Some(Findings {
            controller_passed,
            port_passed,
            is_translating,
            keyboard_passed,
            is_scanning,
            has_mouse_port,
        })
    }

    /// A controller with one port doesn't know the command, so the port still counts as disabled.
    fn enable_second_port(&self) -> bool {
        self.command(ENABLE_SECOND_PORT);
        let has_port = self
            .ask(READ_CONFIGURATION, ANSWER_TIME)
            .is_some_and(|configuration| configuration & SECOND_PORT_DISABLED == 0);
        if !has_port {
            self.disable_second_port();
        }
        has_port
    }

    /// For a mouse that is broken and leaves the keyboard no room.
    pub fn disable_second_port(&self) {
        self.command(DISABLE_SECOND_PORT);
    }

    /// Sends a byte and doesn't wait for the answer, which comes as input.
    pub fn write_to_keyboard(&self, byte: u8) {
        self.send(byte);
    }

    /// As [`Self::write_to_keyboard`].
    pub fn write_to_mouse(&self, byte: u8) {
        self.command(TO_SECOND_PORT);
        self.send(byte);
    }

    /// True if [`Self::take_input`] has something to do.
    pub fn has_input(&self) -> bool {
        let status = self.ports.read_status();
        status != ABSENT && status & STATUS_OUTPUT_FULL != 0
    }

    pub fn take_input(&self) -> Option<Input> {
        let status = self.ports.read_status();
        if status == ABSENT || status & STATUS_OUTPUT_FULL == 0 {
            return None;
        }
        let byte = self.ports.read_data();
        Some(if status & STATUS_FROM_SECOND_PORT == 0 {
            Input::Keyboard(byte)
        } else {
            Input::Mouse(byte)
        })
    }

    fn disable_ports(&self) {
        self.command(DISABLE_FIRST_PORT);
        self.command(DISABLE_SECOND_PORT);
        self.discard_input();
    }

    fn discard_input(&self) {
        for _ in 0..MOST_LEFT_BYTES {
            if !self.ports.wait_for(NEXT_BYTE_TIME, &mut || self.has_input()) {
                return;
            }
            self.take_input();
        }
    }

    fn configure(&self, configuration: u8) {
        self.command(WRITE_CONFIGURATION);
        self.send(configuration);
    }

    fn command(&self, command: u8) {
        self.wait_until_writable();
        self.ports.write_command(command);
    }

    fn send(&self, byte: u8) {
        self.wait_until_writable();
        self.ports.write_data(byte);
    }

    /// If the controller stays busy, the write goes out anyway and the answer to it will be missing.
    fn wait_until_writable(&self) {
        self.ports.wait_for(ANSWER_TIME, &mut || self.ports.read_status() & STATUS_INPUT_FULL == 0);
    }

    fn ask(&self, command: u8, timeout: Duration) -> Option<u8> {
        self.command(command);
        self.answer(timeout)
    }

    /// The next byte that isn't from the second port.
    fn answer(&self, timeout: Duration) -> Option<u8> {
        let mut answer = None;
        self.ports.wait_for(timeout, &mut || {
            answer = match self.take_input() {
                Some(Input::Keyboard(byte)) => Some(byte),
                Some(Input::Mouse(_)) | None => None,
            };
            answer.is_some()
        });
        answer
    }

    /// Returns true if the keyboard has acknowledged the command.
    fn send_to_keyboard(&self, command: u8, timeout: Duration) -> bool {
        for _ in 0..COMMAND_TRIES {
            self.send(command);
            match self.answer_of(&[ACKNOWLEDGED, SEND_AGAIN], timeout) {
                Some(SEND_AGAIN) => {}
                answer => return answer.is_some(),
            }
        }
        false
    }

    /// Skips everything else, which can be keys pressed meanwhile.
    fn answer_of(&self, expected: &[u8], timeout: Duration) -> Option<u8> {
        (0..MOST_LEFT_BYTES)
            .map_while(|_| self.answer(timeout))
            .find(|answer| expected.contains(answer))
    }

    fn reset_keyboard(&self) -> bool {
        const ANSWERS: [u8; 3] = [KEYBOARD_PASSED, KEYBOARD_FAILED[0], KEYBOARD_FAILED[1]];
        self.send_to_keyboard(RESET_KEYBOARD, SELF_TEST_TIME)
            && self.answer_of(&ANSWERS, KEYBOARD_TEST_TIME) == Some(KEYBOARD_PASSED)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;

    /// What a controller gets wrong.
    #[derive(Clone, Copy, Default)]
    struct Faults {
        is_absent: bool,
        is_silent: bool,
        forgets_configuration_in_test: bool,
        fails_tests: bool,
        has_no_keyboard: bool,
        ignores_keyboard_reset: bool,
        resends_wanted: usize,
        never_empties: bool,
        has_one_port: bool,
    }

    struct Fake {
        faults: Faults,
        state: RefCell<State>,
    }

    struct State {
        output: VecDeque<(u8, bool)>,
        configuration: u8,
        expects_configuration: bool,
        resends_left: usize,
        keyboard_commands: Vec<u8>,
        is_for_mouse: bool,
        mouse_commands: Vec<u8>,
    }

    impl Fake {
        fn new(faults: Faults) -> Controller<Self> {
            let state = State {
                output: VecDeque::from([(0x1e, false), (0x08, true), (0x9e, false)]),
                configuration: FIRST_PORT_INTERRUPT | SECOND_PORT_INTERRUPT | 1 << 2,
                expects_configuration: false,
                resends_left: faults.resends_wanted,
                keyboard_commands: Vec::new(),
                is_for_mouse: false,
                mouse_commands: Vec::new(),
            };
            Controller::new(Self { faults, state: RefCell::new(state) })
        }
    }

    impl Ports for Fake {
        fn read_status(&self) -> u8 {
            if self.faults.is_absent {
                return ABSENT;
            }
            if self.faults.never_empties {
                return STATUS_OUTPUT_FULL;
            }
            match self.state.borrow().output.front() {
                Some((_, true)) => STATUS_OUTPUT_FULL | STATUS_FROM_SECOND_PORT,
                Some((_, false)) => STATUS_OUTPUT_FULL,
                None => 0,
            }
        }

        fn read_data(&self) -> u8 {
            self.state.borrow_mut().output.pop_front().map_or(0, |(byte, _)| byte)
        }

        fn write_command(&self, value: u8) {
            let mut state = self.state.borrow_mut();
            if self.faults.is_silent {
                return;
            }
            let answer = match value {
                ENABLE_SECOND_PORT if !self.faults.has_one_port => {
                    state.configuration &= !SECOND_PORT_DISABLED;
                    return;
                }
                DISABLE_SECOND_PORT => {
                    state.configuration |= SECOND_PORT_DISABLED;
                    return;
                }
                TO_SECOND_PORT => {
                    state.is_for_mouse = true;
                    return;
                }
                READ_CONFIGURATION => state.configuration,
                WRITE_CONFIGURATION => {
                    state.expects_configuration = true;
                    return;
                }
                TEST_CONTROLLER if self.faults.fails_tests => 0xfc,
                TEST_CONTROLLER => {
                    if self.faults.forgets_configuration_in_test {
                        state.configuration = 0;
                    }
                    CONTROLLER_PASSED
                }
                TEST_FIRST_PORT => u8::from(self.faults.fails_tests),
                _ => return,
            };
            state.output.push_back((answer, false));
        }

        fn write_data(&self, value: u8) {
            let mut state = self.state.borrow_mut();
            if core::mem::take(&mut state.expects_configuration) {
                state.configuration = value;
                return;
            }
            if core::mem::take(&mut state.is_for_mouse) {
                state.mouse_commands.push(value);
                return;
            }
            state.keyboard_commands.push(value);
            if self.faults.has_no_keyboard {
                return;
            }
            if state.resends_left > 0 {
                state.resends_left -= 1;
                state.output.push_back((SEND_AGAIN, false));
                return;
            }
            match value {
                RESET_KEYBOARD if self.faults.ignores_keyboard_reset => {}
                RESET_KEYBOARD => state.output.extend([(ACKNOWLEDGED, false), (0xaa, false)]),
                _ => state.output.push_back((ACKNOWLEDGED, false)),
            }
        }

        fn wait_for(&self, _: Duration, condition: &mut dyn FnMut() -> bool) -> bool {
            (0..3).any(|_| condition())
        }
    }

    const ALL_WORKED: Findings = Findings {
        controller_passed: true,
        port_passed: true,
        is_translating: true,
        keyboard_passed: true,
        is_scanning: true,
        has_mouse_port: true,
    };
    const BOTH: Interrupts = Interrupts { keyboard: true, mouse: true };
    const EXPECTED_CONFIGURATION: u8 =
        FIRST_PORT_INTERRUPT | SECOND_PORT_INTERRUPT | 1 << 2 | TRANSLATION;

    #[test]
    fn a_good_controller_ends_up_configured_and_empty() {
        for forgets_configuration_in_test in [false, true] {
            let controller =
                Fake::new(Faults { forgets_configuration_in_test, ..Faults::default() });
            assert_eq!(controller.start(BOTH), Some(ALL_WORKED));
            assert!(!controller.has_input());
            let state = controller.ports.state.borrow();
            assert_eq!(state.configuration, EXPECTED_CONFIGURATION);
            assert_eq!(state.keyboard_commands, [RESET_KEYBOARD, ENABLE_SCANNING]);
        }
        let controller = Fake::new(Faults::default());
        controller.start(Interrupts { keyboard: false, mouse: true });
        let configuration = controller.ports.state.borrow().configuration;
        assert_eq!(configuration, EXPECTED_CONFIGURATION & !FIRST_PORT_INTERRUPT);
    }

    #[test]
    fn a_missing_second_port_stays_off() {
        let controller = Fake::new(Faults { has_one_port: true, ..Faults::default() });
        let expected = Findings { has_mouse_port: false, ..ALL_WORKED };
        assert_eq!(controller.start(BOTH), Some(expected));
        let configuration = controller.ports.state.borrow().configuration;
        let without_mouse = EXPECTED_CONFIGURATION & !SECOND_PORT_INTERRUPT | SECOND_PORT_DISABLED;
        assert_eq!(configuration, without_mouse);
    }

    #[test]
    fn bytes_reach_the_device_that_they_are_for() {
        let controller = Fake::new(Faults::default());
        controller.start(BOTH);
        controller.write_to_mouse(0xf4);
        controller.write_to_keyboard(0xed);
        let state = controller.ports.state.borrow();
        assert_eq!(state.mouse_commands, [0xf4]);
        assert_eq!(state.keyboard_commands.last(), Some(&0xed));
    }

    #[test]
    fn a_missing_or_silent_controller_is_none() {
        assert_eq!(Fake::new(Faults { is_absent: true, ..Faults::default() }).start(BOTH), None);
        assert_eq!(Fake::new(Faults { is_silent: true, ..Faults::default() }).start(BOTH), None);
    }

    #[test]
    fn failing_optional_steps_do_not_lose_the_keyboard() {
        let faults =
            Faults { fails_tests: true, ignores_keyboard_reset: true, ..Faults::default() };
        let controller = Fake::new(faults);
        let findings = controller.start(BOTH).unwrap();
        assert!(!findings.controller_passed && !findings.port_passed && !findings.keyboard_passed);
        assert!(findings.is_scanning && findings.has_keyboard());
        let state = controller.ports.state.borrow();
        assert_eq!(state.configuration, EXPECTED_CONFIGURATION);
        assert_eq!(state.keyboard_commands, [RESET_KEYBOARD, SET_DEFAULTS, ENABLE_SCANNING]);
    }

    #[test]
    fn commands_are_sent_again_a_few_times() {
        let start = |resends_wanted| {
            Fake::new(Faults { resends_wanted, ..Faults::default() }).start(BOTH).unwrap()
        };
        assert_eq!(start(2), ALL_WORKED);
        assert!(!start(100).has_keyboard());
    }

    #[test]
    fn a_missing_keyboard_and_an_endless_one_are_survived() {
        let findings = Fake::new(Faults { has_no_keyboard: true, ..Faults::default() }).start(BOTH);
        assert!(!findings.unwrap().has_keyboard());
        let endless = Fake::new(Faults { never_empties: true, ..Faults::default() }).start(BOTH);
        assert!(endless.is_some());
    }

    #[test]
    fn bytes_from_the_second_port_are_told_apart() {
        let controller = Fake::new(Faults::default());
        assert_eq!(controller.take_input(), Some(Input::Keyboard(0x1e)));
        assert_eq!(controller.take_input(), Some(Input::Mouse(0x08)));
        assert_eq!(controller.take_input(), Some(Input::Keyboard(0x9e)));
        assert_eq!(controller.take_input(), None);
    }
}
