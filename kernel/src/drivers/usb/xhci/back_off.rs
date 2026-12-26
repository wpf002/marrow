//! When to look at a port again that loses its devices in quick succession.

use crate::time::Instant;
use core::time::Duration;

/// The rests begin with this loss.
const FIRST_LOSS_TO_REST: u32 = 5;
const FIRST_REST: Duration = Duration::from_millis(250);
const LONGEST_REST: Duration = Duration::from_secs(8);
/// A port that keeps its device, or has none, for so long starts anew. Someone who plugs a device in
/// and out once a second gives it that time.
const QUIET_TIME: Duration = Duration::from_millis(300);

#[derive(Default)]
pub struct BackOff {
    losses: u32,
    rests_until: Option<Instant>,
    /// Since when the port is known to have kept its device or to have none. Unknown after a loss,
    /// because nobody looks at a port that rests.
    quiet_since: Option<Instant>,
}

impl BackOff {
    /// Comes before a device is set up or removed. `now` is when the port reported it.
    pub fn note_change(&mut self, now: Instant) {
        if self.quiet_since.is_some_and(|start| start + QUIET_TIME <= now) {
            self.losses = 0;
        }
        self.quiet_since = None;
    }

    /// For a port that was found without a device.
    pub fn note_empty(&mut self, now: Instant) {
        self.quiet_since.get_or_insert(now);
    }

    pub fn note_attached(&mut self, now: Instant) {
        self.quiet_since = Some(now);
    }

    /// For a device that is gone or was never stable. Returns true if the rests begin with it.
    pub fn note_loss(&mut self, now: Instant) -> bool {
        self.losses = self.losses.saturating_add(1);
        self.rests_until = Some(now + rest_after(self.losses));
        self.quiet_since = None;
        self.losses == FIRST_LOSS_TO_REST
    }

    /// Zero if the port doesn't rest.
    pub fn remaining_rest(&self, now: Instant) -> Duration {
        self.rests_until.map_or(Duration::ZERO, |end| end.duration_since(now))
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

    const NO_REST: Duration = Duration::ZERO;

    fn lose_four(back_off: &mut BackOff) {
        for _ in 0..4 {
            back_off.note_change(at(0));
            assert!(!back_off.note_loss(at(0)));
            assert_eq!(back_off.remaining_rest(at(0)), NO_REST);
        }
    }

    #[test]
    fn rests_double_however_late_the_port_is_served() {
        let mut back_off = BackOff::default();
        lose_four(&mut back_off);
        let mut now = 0;
        for rest in [250, 500, 1000, 2000, 4000, 8000, 8000] {
            back_off.note_change(at(now));
            assert_eq!(back_off.note_loss(at(now)), rest == 250);
            assert_eq!(back_off.remaining_rest(at(now)), Duration::from_millis(rest));
            assert_eq!(back_off.remaining_rest(at(now + rest)), NO_REST);
            now += rest + 5000;
        }
    }

    #[test]
    fn only_an_empty_port_or_a_device_that_stays_starts_the_count_anew() {
        for note_quiet in [BackOff::note_empty, BackOff::note_attached] {
            for (quiet, begins_to_rest) in [(299, true), (300, false)] {
                let mut back_off = BackOff::default();
                lose_four(&mut back_off);
                note_quiet(&mut back_off, at(1000));
                back_off.note_change(at(1000 + quiet));
                assert_eq!(back_off.note_loss(at(1000 + quiet)), begins_to_rest);
            }
        }
    }

    #[test]
    fn a_device_that_could_not_be_set_up_ends_the_quiet_time() {
        let mut back_off = BackOff::default();
        lose_four(&mut back_off);
        back_off.note_empty(at(1000));
        back_off.note_change(at(1100));
        // Given up, and unplugged soon after.
        back_off.note_empty(at(1290));
        back_off.note_change(at(1310));
        assert!(back_off.note_loss(at(1310)));
    }

    #[test]
    fn a_port_is_empty_since_it_was_first_found_so() {
        let mut back_off = BackOff::default();
        lose_four(&mut back_off);
        back_off.note_empty(at(1000));
        back_off.note_empty(at(1299));
        back_off.note_change(at(1300));
        assert!(!back_off.note_loss(at(1300)));
    }
}
