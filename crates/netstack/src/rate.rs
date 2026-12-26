//! Limits on how often the stack answers.

use core::time::Duration;

const PERIOD: Duration = Duration::from_secs(1);

/// Allows a number of events in each second.
#[derive(Clone, Copy, Default)]
pub(crate) struct RateLimit {
    started: Option<Duration>,
    count: u32,
}

impl RateLimit {
    pub fn allows(&mut self, limit: u32, now: Duration) -> bool {
        if self.started.is_none_or(|started| now.saturating_sub(started) >= PERIOD) {
            *self = Self { started: Some(now), count: 0 };
        }
        self.count += u32::from(self.count <= limit);
        self.count <= limit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_has_its_number_of_events_and_no_more() {
        let mut limit = RateLimit::default();
        let count = |limit: &mut RateLimit, now| {
            (0..100).filter(|_| limit.allows(10, Duration::from_millis(now))).count()
        };
        assert_eq!(count(&mut limit, 500), 10);
        assert_eq!(count(&mut limit, 1499), 0);
        assert_eq!(count(&mut limit, 1500), 10);
    }
}
