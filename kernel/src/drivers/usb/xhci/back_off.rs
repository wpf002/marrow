//! When to look at a port again that loses its devices in quick succession.

use crate::time::Instant;
use core::time::Duration;

/// The rests begin with this loss.
const FIRST_LOSS_TO_REST: u32 = 5;
const FIRST_REST: Duration = Duration::from_millis(250);
const LONGEST_REST: Duration = Duration::from_secs(8);
/// A port that kept its device, or had none, for so long starts anew. It is short enough for someone
/// who plugs a device in and out all the time, and a port that loses more is mostly at rest.
const QUIET_TIME: Duration = Duration::from_millis(500);

#[derive(Default)]
pub struct BackOff {
    losses: u32,
    /// When the last device was set up or lost, or when the rest after that ends.
    quiet_since: Option<Instant>,
}

impl BackOff {
    /// Comes before a device is set up or removed.
    pub fn note_change(&mut self, now: Instant) {
        if self.quiet_since.is_some_and(|start| start + QUIET_TIME <= now) {
            self.losses = 0;
        }
    }

    pub fn note_attached(&mut self, now: Instant) {
        self.quiet_since = Some(now);
    }

    /// For a device that is gone or was never stable. Returns true if the rests begin with it.
    pub fn note_loss(&mut self, now: Instant) -> bool {
        self.losses = self.losses.saturating_add(1);
        self.quiet_since = Some(now + rest_after(self.losses));
        self.losses == FIRST_LOSS_TO_REST
    }

    pub fn is_resting(&self, now: Instant) -> bool {
        self.quiet_since.is_some_and(|end| now < end)
    }
}

fn rest_after(losses: u32) -> Duration {
    let Some(doublings) = losses.checked_sub(FIRST_LOSS_TO_REST) else { return Duration::ZERO };
    let factor = 1_u32.checked_shl(doublings).unwrap_or(u32::MAX);
    FIRST_REST.saturating_mul(factor).min(LONGEST_REST)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(milliseconds: u64) -> Instant {
        Instant::from_nanoseconds(milliseconds * 1_000_000)
    }

    /// Loses a device that took a second to set up. Returns whether the rests begin.
    fn lose(back_off: &mut BackOff, start: u64) -> bool {
        back_off.note_change(at(start));
        back_off.note_loss(at(start + 1000))
    }

    #[test]
    fn quick_losses_make_the_rests_longer() {
        let mut back_off = BackOff::default();
        for loss in 0..4 {
            assert!(!lose(&mut back_off, loss * 1499));
            assert!(!back_off.is_resting(at(loss * 1499 + 1000)));
        }
        assert!(lose(&mut back_off, 5500));
        assert!(back_off.is_resting(at(6749)) && !back_off.is_resting(at(6750)));
        assert!(!lose(&mut back_off, 7249));
        assert!(back_off.is_resting(at(8748)) && !back_off.is_resting(at(8749)));
        for _ in 0..100 {
            lose(&mut back_off, 9000);
        }
        assert!(back_off.is_resting(at(17_999)) && !back_off.is_resting(at(18_000)));
    }

    #[test]
    fn a_quiet_time_starts_the_count_anew() {
        let mut back_off = BackOff::default();
        for loss in 0..20 {
            assert!(!lose(&mut back_off, loss * 1500));
            assert!(!back_off.is_resting(at(loss * 1500 + 1000)));
        }
    }

    #[test]
    fn only_a_device_that_stays_starts_the_count_anew() {
        for (stay, begins_to_rest) in [(499, true), (500, false)] {
            let mut back_off = BackOff::default();
            (0..4).for_each(|_| assert!(!back_off.note_loss(at(0))));
            back_off.note_change(at(100));
            back_off.note_attached(at(1000));
            back_off.note_change(at(1000 + stay));
            assert_eq!(back_off.note_loss(at(1000 + stay)), begins_to_rest);
        }
    }
}
