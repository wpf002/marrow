//! Input devices. All keyboards together give one stream of [`KeyEvent`]s.

pub mod keyboards;
pub mod keys;

pub use keyboards::KeyEvent;
pub use keys::{KeyCode, KeySet, Modifiers};

#[cfg(target_os = "none")]
pub use shared::{Keyboard, dropped_key_events, read_key};

#[cfg(target_os = "none")]
mod shared {
    use super::keyboards::{KeyEvent, KeyboardId, Keyboards};
    use super::keys::{KeyCode, KeySet};
    use crate::sync::SpinLock;
    use crate::task::WaitQueue;
    use core::time::Duration;

    static KEYBOARDS: SpinLock<Keyboards> = SpinLock::new(Keyboards::new());
    static READERS: WaitQueue = WaitQueue::new();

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

    /// Events that were dropped because nobody read them.
    pub fn dropped_key_events() -> u64 {
        KEYBOARDS.lock().dropped()
    }
}
