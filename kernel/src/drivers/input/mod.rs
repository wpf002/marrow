//! Input devices. All keyboards together give one stream of [`KeyEvent`]s.

pub mod events;
pub mod keyboards;
pub mod keys;

pub use keyboards::KeyEvent;
pub use keys::{KeyCode, KeySet, Modifiers};

#[cfg(target_os = "none")]
pub use shared::*;

#[cfg(target_os = "none")]
mod shared {
    use super::events::EventQueue;
    use super::keyboards::{KeyEvent, KeyboardId, Keyboards};
    use super::keys::{KeyCode, KeySet};
    use crate::sync::SpinLock;
    use crate::task::{WaitQueue, notify_pollers};
    use abi::RawInputEvent;
    use core::time::Duration;

    static KEYBOARDS: SpinLock<Keyboards> = SpinLock::new(Keyboards::new());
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
            KEYBOARDS.lock().set_key(self.0, key, is_pressed);
            READERS.wake_all();
        }

        /// For keyboards that report all keys that are down.
        pub fn set_held(&self, held: KeySet) {
            KEYBOARDS.lock().set_held(self.0, held);
            READERS.wake_all();
        }

        /// For a keyboard whose events were lost. Keys that are still down count as pressed again
        /// once it says so.
        pub fn release_all(&self) {
            self.set_held(KeySet::EMPTY);
        }
    }

    impl Drop for Keyboard {
        fn drop(&mut self) {
            KEYBOARDS.lock().detach(self.0);
            READERS.wake_all();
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
