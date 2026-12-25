//! When to look at a port again whose devices are always gone before they are set up.

use crate::time::Instant;
use core::time::Duration;

/// So many in a row are no reason to wait.
const TOLERATED_LOSSES: u32 = 5;
const FIRST_REST: Duration = Duration::from_millis(250);
const LONGEST_REST: Duration = Duration::from_secs(8);

#[derive(Default)]
pub struct BackOff {
    losses: u32,
    rests_until: Option<Instant>,
}

impl BackOff {
    /// Returns true for the loss with which the rests begin.
    pub fn note_loss(&mut self, now: Instant) -> bool {
        self.losses = self.losses.saturating_add(1);
        let Some(doublings) = self.losses.checked_sub(TOLERATED_LOSSES) else { return false };
        let factor = 1_u32.checked_shl(doublings).unwrap_or(u32::MAX);
        self.rests_until = Some(now + FIRST_REST.saturating_mul(factor).min(LONGEST_REST));
        doublings == 0
    }

    pub fn note_success(&mut self) {
        *self = Self::default();
    }

    pub fn is_resting(&self, now: Instant) -> bool {
        self.rests_until.is_some_and(|end| now < end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(milliseconds: u64) -> Instant {
        Instant::from_nanoseconds(milliseconds * 1_000_000)
    }

    #[test]
    fn rests_get_longer_until_a_device_stays() {
        let mut back_off = BackOff::default();
        for _ in 1..TOLERATED_LOSSES {
            assert!(!back_off.note_loss(at(0)));
            assert!(!back_off.is_resting(at(0)));
        }
        assert!(back_off.note_loss(at(0)));
        assert!(back_off.is_resting(at(249)) && !back_off.is_resting(at(250)));
        assert!(!back_off.note_loss(at(1000)));
        assert!(back_off.is_resting(at(1499)) && !back_off.is_resting(at(1500)));
        for _ in 0..100 {
            back_off.note_loss(at(2000));
        }
        assert!(back_off.is_resting(at(9999)) && !back_off.is_resting(at(10_000)));
        back_off.note_success();
        assert!(!back_off.is_resting(at(2000)));
        assert!(!back_off.note_loss(at(2000)));
        assert!(!back_off.is_resting(at(2000)));
    }
}
