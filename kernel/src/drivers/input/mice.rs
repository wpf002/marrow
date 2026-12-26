//! Merges the buttons of all mice, so that programs see one pointer.

use abi::{InputKind, RawInputEvent, buttons};

const MOST_MICE: usize = 16;
const BUTTONS: [(u8, u32); 3] =
    [(1 << 0, buttons::LEFT), (1 << 1, buttons::RIGHT), (1 << 2, buttons::MIDDLE)];

/// What a mouse tells at one time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MouseReport {
    /// The buttons that are down: left, right and middle from bit 0 on. Other bits mean nothing.
    pub buttons: u8,
    pub right: i32,
    pub down: i32,
    /// Steps of the wheel towards the user.
    pub wheel: i32,
}

/// A place in the table of mice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MouseId(usize);

/// A button goes down with the first mouse that presses it and up with the last one that releases it.
pub struct Mice {
    /// The buttons that each mouse holds down.
    held: [Option<u8>; MOST_MICE],
}

impl Mice {
    pub const fn new() -> Self {
        Self { held: [None; MOST_MICE] }
    }

    /// Returns `None` if there are too many mice.
    pub fn attach(&mut self) -> Option<MouseId> {
        let index = self.held.iter().position(Option::is_none)?;
        self.held[index] = Some(0);
        Some(MouseId(index))
    }

    /// Forgets a mouse. Its buttons must have been released with an empty report.
    pub fn detach(&mut self, id: MouseId) {
        self.held[id.0] = None;
    }

    /// Hands `send` what the report changes. The movement comes first, because the buttons belong to
    /// the place where it ends.
    pub fn report(
        &mut self,
        id: MouseId,
        report: MouseReport,
        modifiers: u32,
        mut send: impl FnMut(RawInputEvent),
    ) {
        let MouseReport { buttons, right, down, wheel } = report;
        let before = self.all_held();
        self.held[id.0] = Some(buttons);
        let after = self.all_held();
        let event = |kind: InputKind| RawInputEvent {
            kind: kind as u32,
            modifiers,
            ..RawInputEvent::default()
        };
        if (right, down) != (0, 0) {
            send(RawInputEvent { x: right, y: down, ..event(InputKind::PointerMoved) });
        }
        for (bit, code) in BUTTONS {
            match (before & bit != 0, after & bit != 0) {
                (false, true) => send(RawInputEvent { code, ..event(InputKind::ButtonPressed) }),
                (true, false) => send(RawInputEvent { code, ..event(InputKind::ButtonReleased) }),
                _ => {}
            }
        }
        if wheel != 0 {
            send(RawInputEvent { y: wheel, ..event(InputKind::WheelTurned) });
        }
    }

    fn all_held(&self) -> u8 {
        self.held.iter().flatten().fold(0, |all, held| all | held)
    }
}

impl Default for Mice {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(mice: &mut Mice, id: MouseId, report: MouseReport) -> Vec<(u32, u32, i32, i32)> {
        let mut events = Vec::new();
        mice.report(id, report, 5, |event| {
            assert_eq!((event.modifiers, event.character), (5, 0));
            events.push((event.kind, event.code, event.x, event.y));
        });
        events
    }

    const MOVED: u32 = InputKind::PointerMoved as u32;
    const PRESSED: u32 = InputKind::ButtonPressed as u32;
    const RELEASED: u32 = InputKind::ButtonReleased as u32;
    const TURNED: u32 = InputKind::WheelTurned as u32;

    #[test]
    fn a_report_becomes_a_movement_then_buttons_then_the_wheel() {
        let mut mice = Mice::new();
        let mouse = mice.attach().unwrap();
        let all = MouseReport { buttons: 0b1111_1101, right: 3, down: -4, wheel: 1 };
        assert_eq!(
            report(&mut mice, mouse, all),
            [
                (MOVED, 0, 3, -4),
                (PRESSED, buttons::LEFT, 0, 0),
                (PRESSED, buttons::MIDDLE, 0, 0),
                (TURNED, 0, 0, 1)
            ]
        );
        assert_eq!(report(&mut mice, mouse, MouseReport { buttons: 5, ..Default::default() }), []);
        let released = [(RELEASED, buttons::LEFT, 0, 0), (RELEASED, buttons::MIDDLE, 0, 0)];
        assert_eq!(report(&mut mice, mouse, MouseReport::default()), released);
    }

    #[test]
    fn a_button_is_down_while_any_mouse_holds_it() {
        let mut mice = Mice::new();
        let [first, second] = [(); 2].map(|()| mice.attach().unwrap());
        let left = MouseReport { buttons: 1, ..Default::default() };
        assert_eq!(report(&mut mice, first, left), [(PRESSED, buttons::LEFT, 0, 0)]);
        assert_eq!(report(&mut mice, second, left), []);
        assert_eq!(report(&mut mice, first, MouseReport::default()), []);
        let released = report(&mut mice, second, MouseReport::default());
        assert_eq!(released, [(RELEASED, buttons::LEFT, 0, 0)]);
    }

    #[test]
    fn there_is_a_limit_for_mice() {
        let mut mice = Mice::new();
        let ids: Vec<_> = core::iter::from_fn(|| mice.attach()).collect();
        assert_eq!(ids.len(), MOST_MICE);
        mice.detach(ids[7]);
        assert_eq!(mice.attach(), Some(ids[7]));
    }
}
