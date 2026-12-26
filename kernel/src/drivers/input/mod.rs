//! Input devices. All keyboards together give one stream of [`KeyEvent`]s, and all mice move one
//! pointer.

pub mod events;
pub mod keyboards;
pub mod keys;
pub mod mice;

pub use keyboards::{KeyEvent, Lights};
pub use keys::{KeyCode, KeySet, Modifiers};
pub use mice::MouseReport;

#[cfg(target_os = "none")]
pub use shared::*;

#[cfg(target_os = "none")]
mod shared {
    use super::events::{EventQueue, modifier_bits};
    use super::keyboards::{KeyEvent, KeyboardId, Keyboards, Lights};
    use super::keys::{KeyCode, KeySet};
    use super::mice::{Mice, MouseId, MouseReport};
    use crate::interrupts::InterruptLine;
    use crate::sync::SpinLock;
    use crate::task::{WaitQueue, notify_pollers};
    use abi::RawInputEvent;
    use alloc::vec::Vec;
    use core::time::Duration;

    static KEYBOARDS: SpinLock<Keyboards> = SpinLock::new(Keyboards::new());
    static MICE: SpinLock<Mice> = SpinLock::new(Mice::new());
    /// The drivers that must learn when [`lights`] changes.
    static LIGHT_WATCHERS: SpinLock<Vec<&InterruptLine>> = SpinLock::new(Vec::new());
    static READERS: WaitQueue = WaitQueue::new();
    static EVENTS: SpinLock<Events> = SpinLock::new(Events { queue: None, opened: 0 });

    struct Events {
        /// `None` while no program has the display.
        queue: Option<EventQueue>,
        /// How often a program has got the display.
        opened: u64,
    }

    /// A driver's side of one keyboard. Dropping it releases all keys that the keyboard holds.
    pub struct Keyboard(KeyboardId);

    impl Keyboard {
        /// Returns `None` if there are too many keyboards.
        pub fn attach() -> Option<Self> {
            KEYBOARDS.lock().attach().map(Self)
        }

        pub fn set_key(&self, key: KeyCode, is_pressed: bool) {
            change_keys(|keyboards| keyboards.set_key(self.0, key, is_pressed));
        }

        /// For keyboards that report all keys that are down.
        pub fn set_held(&self, held: KeySet) {
            change_keys(|keyboards| keyboards.set_held(self.0, held));
        }

        /// For a keyboard whose events were lost. Keys that are still down count as pressed again
        /// once it says so.
        pub fn release_all(&self) {
            self.set_held(KeySet::EMPTY);
        }
    }

    impl Drop for Keyboard {
        fn drop(&mut self) {
            change_keys(|keyboards| keyboards.detach(self.0));
        }
    }

    fn change_keys(change: impl FnOnce(&mut Keyboards)) {
        let have_lights_changed = {
            let mut keyboards = KEYBOARDS.lock();
            let before = keyboards.lights();
            change(&mut keyboards);
            keyboards.lights() != before
        };
        READERS.wake_all();
        if have_lights_changed {
            LIGHT_WATCHERS.lock().iter().for_each(|line| line.wake_waiters());
        }
    }

    pub fn lights() -> Lights {
        KEYBOARDS.lock().lights()
    }

    /// Wakes the threads that wait at `line` whenever [`lights`] changes.
    pub fn watch_lights(line: &'static InterruptLine) {
        LIGHT_WATCHERS.lock().push(line);
    }

    /// A driver's side of one mouse. Dropping it releases the buttons that the mouse holds.
    pub struct Mouse(MouseId);

    impl Mouse {
        /// Returns `None` if there are too many mice.
        pub fn attach() -> Option<Self> {
            MICE.lock().attach().map(Self)
        }

        pub fn report(&self, report: MouseReport) {
            let modifiers = modifier_bits(KEYBOARDS.lock().modifiers());
            MICE.lock().report(self.0, report, modifiers, push_event);
        }

        /// For a mouse whose reports were lost.
        pub fn release_all(&self) {
            self.report(MouseReport::default());
        }
    }

    impl Drop for Mouse {
        fn drop(&mut self) {
            self.release_all();
            MICE.lock().detach(self.0);
        }
    }

    /// Waits up to `timeout` for the next event of any keyboard.
    pub fn read_key(timeout: Duration) -> Option<KeyEvent> {
        let mut event = None;
        READERS.wait_until_timeout(timeout, || {
            event = KEYBOARDS.lock().next_event();
            event.is_some()
        });
        event
    }

    /// Gives all input to a program from now on.
    pub fn open_events() {
        let mut events = EVENTS.lock();
        events.queue = Some(EventQueue::new());
        events.opened += 1;
    }

    pub fn close_events() {
        EVENTS.lock().queue = None;
    }

    /// Tells apart the times in which programs have the input. `None` while the terminal has it.
    pub fn owner_of_events() -> Option<u64> {
        let events = EVENTS.lock();
        events.queue.is_some().then_some(events.opened)
    }

    pub fn has_events() -> bool {
        EVENTS.lock().queue.as_ref().is_some_and(|queue| !queue.is_empty())
    }

    /// Does nothing while no program has the display.
    pub fn push_event(event: RawInputEvent) {
        if let Some(queue) = &mut EVENTS.lock().queue {
            queue.push(event);
        }
        notify_pollers();
    }

    pub fn pop_event() -> Option<RawInputEvent> {
        EVENTS.lock().queue.as_mut()?.pop()
    }

    /// Events that were dropped because nobody read them.
    pub fn dropped_key_events() -> u64 {
        KEYBOARDS.lock().dropped()
    }
}
