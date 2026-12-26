//! The terminals that programs know as a descriptor: keys go in, and text comes out.
//!
//! That of the machine takes its input from every keyboard and the serial port, and its output goes to
//! the screen and the serial port. The others belong to windows, whose programs send the keys and read
//! the output. [`state::State`] knows nothing of these. A program that reads edits the line on its own
//! thread. What programs and the editor write goes into a buffer, which a thread of the kernel or the
//! program with the window empties.

pub mod keyboard;
pub mod output;
pub mod state;

use abi::limits::TERMINALS;

#[cfg(target_os = "none")]
mod device;
#[cfg(target_os = "none")]
mod input;
#[cfg(target_os = "none")]
mod serial_input;
#[cfg(target_os = "none")]
mod window;
#[cfg(target_os = "none")]
pub use device::*;
#[cfg(target_os = "none")]
pub use input::start;
#[cfg(target_os = "none")]
pub use window::{create, read_output, resize, window_readiness, write_keys};

/// A terminal. Whoever has one of a window holds a reference to one of its [`Side`]s.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalId(u8);

impl TerminalId {
    /// Is always there.
    pub const MACHINE: Self = Self(0);
    pub const COUNT: usize = TERMINALS + 1;

    pub fn index(self) -> usize {
        self.0.into()
    }

    #[cfg(test)]
    pub const fn for_test(number: u8) -> Self {
        Self(number)
    }

    #[cfg(any(test, target_os = "none"))]
    fn all() -> impl Iterator<Item = Self> {
        (0..Self::COUNT).map(|index| Self(index as u8))
    }
}

/// What a reference to a terminal is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// A descriptor that shows the output and sends keys.
    Window,
    /// A descriptor that programs read from and write to.
    Program,
    /// A process whose terminal it is.
    Process,
}

/// How many references of each kind a terminal of a window has.
#[derive(Clone, Copy, Debug, Default)]
pub struct References([usize; 3]);

impl References {
    pub const NONE: Self = Self([0; 3]);

    pub fn count(&self, side: Side) -> usize {
        self.0[side as usize]
    }

    pub fn add(&mut self, side: Side) {
        self.0[side as usize] += 1;
    }

    /// Returns whether that was the last one of its kind.
    pub fn remove(&mut self, side: Side) -> bool {
        self.0[side as usize] -= 1;
        self.count(side) == 0
    }

    /// Whether another terminal can take the place of this one.
    pub fn is_free(&self) -> bool {
        self.0 == [0; 3]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminal_is_free_when_nobody_has_any_side() {
        let sides = [Side::Window, Side::Program, Side::Process];
        for last in sides {
            let mut references = References::NONE;
            assert!(references.is_free());
            sides.into_iter().for_each(|side| references.add(side));
            references.add(last);
            for side in sides.into_iter().filter(|side| *side != last) {
                assert!(references.remove(side));
            }
            assert!(!references.remove(last) && !references.is_free());
            assert!(references.remove(last) && references.is_free());
        }
        assert_eq!(TerminalId::all().next(), Some(TerminalId::MACHINE));
    }
}
