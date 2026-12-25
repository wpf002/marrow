//! Whether writes that a disk has answered may have been lost before a flush.

/// Counts the writes to one disk, whose cache is empty again after it was without power.
#[derive(Default)]
pub struct WriteCache {
    /// Writes that were given to the disk.
    written: u64,
    /// How many of them are safe, or have been reported as lost.
    settled: u64,
    seen_power_losses: u32,
    has_lost_writes: bool,
}

/// What was known when a flush started.
#[derive(Clone, Copy)]
pub struct FlushStart {
    written: u64,
    power_losses: u32,
    had_unsettled_writes: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WritesLost;

impl WriteCache {
    /// Comes before the write itself. `power_losses` is how often the disk may have been without
    /// power so far, here and in all other calls.
    pub fn note_write(&mut self, power_losses: u32) {
        self.note_power_losses(power_losses);
        self.written += 1;
    }

    pub fn start_flush(&mut self, power_losses: u32) -> FlushStart {
        self.note_power_losses(power_losses);
        let had_unsettled_writes = self.written > self.settled;
        FlushStart { written: self.written, power_losses, had_unsettled_writes }
    }

    /// Call this when the disk says that the flush has succeeded. Each loss is reported by every
    /// flush during which it happened, or else by the next one.
    pub fn end_flush(&mut self, start: FlushStart, power_losses: u32) -> Result<(), WritesLost> {
        self.note_power_losses(power_losses);
        let is_lost = self.has_lost_writes
            || start.had_unsettled_writes && start.power_losses != power_losses;
        self.has_lost_writes = false;
        self.settled = self.settled.max(start.written);
        if is_lost { Err(WritesLost) } else { Ok(()) }
    }

    fn note_power_losses(&mut self, power_losses: u32) {
        self.has_lost_writes |=
            self.seen_power_losses != power_losses && self.written > self.settled;
        self.seen_power_losses = power_losses;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flush(cache: &mut WriteCache, before: u32, after: u32) -> Result<(), WritesLost> {
        let start = cache.start_flush(before);
        cache.end_flush(start, after)
    }

    #[test]
    fn a_loss_of_power_before_the_flush_is_reported_once() {
        let mut cache = WriteCache::default();
        cache.note_write(0);
        assert_eq!(flush(&mut cache, 1, 1), Err(WritesLost));
        assert_eq!(flush(&mut cache, 1, 1), Ok(()));
    }

    #[test]
    fn later_writes_do_not_hide_a_loss() {
        let mut cache = WriteCache::default();
        cache.note_write(0);
        cache.note_write(1);
        assert_eq!(flush(&mut cache, 1, 1), Err(WritesLost));
    }

    #[test]
    fn without_unflushed_writes_nothing_is_lost() {
        let mut cache = WriteCache::default();
        assert_eq!(flush(&mut cache, 0, 1), Ok(()));
        cache.note_write(1);
        assert_eq!(flush(&mut cache, 1, 1), Ok(()));
        assert_eq!(flush(&mut cache, 2, 3), Ok(()));
        cache.note_write(3);
        assert_eq!(flush(&mut cache, 3, 3), Ok(()));
    }

    #[test]
    fn every_flush_during_a_loss_reports_it() {
        let mut cache = WriteCache::default();
        cache.note_write(0);
        let starts = [cache.start_flush(0), cache.start_flush(0)];
        assert_eq!(starts.map(|start| cache.end_flush(start, 1)), [Err(WritesLost); 2]);
        assert_eq!(flush(&mut cache, 1, 1), Ok(()));
    }

    #[test]
    fn a_write_during_a_flush_is_not_settled_by_it() {
        let mut cache = WriteCache::default();
        let start = cache.start_flush(0);
        cache.note_write(0);
        assert_eq!(cache.end_flush(start, 0), Ok(()));
        assert_eq!(flush(&mut cache, 1, 1), Err(WritesLost));
    }
}
