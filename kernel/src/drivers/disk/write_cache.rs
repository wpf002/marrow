//! Whether writes that a disk has answered may have been lost before a flush.

/// Counts the writes to one disk, whose cache may be empty after each reset.
#[derive(Default)]
pub struct WriteCache {
    /// Writes that were given to the disk.
    written: u64,
    /// How many of them are safe, or have been reported as lost.
    settled: u64,
    /// Of this many writes, those that aren't settled may be lost.
    doubtful: u64,
    seen_resets: u32,
}

/// What was known when a flush started.
#[derive(Clone, Copy)]
pub struct FlushStart {
    written: u64,
    resets: u32,
    had_unsettled_writes: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WritesLost;

impl WriteCache {
    /// Comes before the write itself. `resets` is how often the disk has been reset so far, here and
    /// in all other calls.
    pub fn note_write(&mut self, resets: u32) {
        self.note_resets(resets);
        self.written += 1;
    }

    pub fn start_flush(&mut self, resets: u32) -> FlushStart {
        self.note_resets(resets);
        let had_unsettled_writes = self.written > self.settled;
        FlushStart { written: self.written, resets, had_unsettled_writes }
    }

    /// Call this when the disk says that the flush has succeeded. Writes that may be lost are
    /// reported by every flush during which that happened, or else by the first one that started
    /// after them.
    pub fn end_flush(&mut self, start: FlushStart, resets: u32) -> Result<(), WritesLost> {
        self.note_resets(resets);
        let is_lost =
            self.doubtful > self.settled || start.had_unsettled_writes && start.resets != resets;
        self.settled = self.settled.max(start.written);
        if is_lost { Err(WritesLost) } else { Ok(()) }
    }

    /// Call this when the flush has failed. The disk may have dropped what it couldn't store, and
    /// the next flush wouldn't mention that.
    pub fn fail_flush(&mut self, start: FlushStart) {
        self.doubtful = self.doubtful.max(start.written);
    }

    fn note_resets(&mut self, resets: u32) {
        if self.seen_resets != resets {
            self.seen_resets = resets;
            self.doubtful = self.written;
        }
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
    fn a_reset_before_the_flush_is_reported_once() {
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

    #[test]
    fn a_failed_flush_makes_the_next_one_report_a_loss() {
        let mut cache = WriteCache::default();
        cache.note_write(0);
        let start = cache.start_flush(0);
        cache.fail_flush(start);
        assert_eq!(flush(&mut cache, 0, 0), Err(WritesLost));
        assert_eq!(flush(&mut cache, 0, 0), Ok(()));
    }

    #[test]
    fn a_flush_does_not_answer_for_writes_that_came_after_its_start() {
        let mut cache = WriteCache::default();
        cache.note_write(0);
        let start = cache.start_flush(0);
        cache.note_write(0);
        assert_eq!(cache.end_flush(start, 1), Err(WritesLost));
        assert_eq!(flush(&mut cache, 1, 1), Err(WritesLost));
        assert_eq!(flush(&mut cache, 1, 1), Ok(()));
    }
}
