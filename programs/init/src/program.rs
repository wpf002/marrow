//! A program that `init` keeps running, without the calls that start it.

use core::time::Duration;

/// Between two starts, so a program that ends at once doesn't take all of the CPU.
const SHORTEST_PAUSE: Duration = Duration::from_secs(1);
/// One that ends earlier has failed.
const SHORTEST_USE: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Running(u64),
    /// Until its time has come.
    Waiting(Duration),
    GivenUp,
}

pub struct Program {
    /// After so many failures in a row it isn't started again.
    most_failures: Option<u32>,
    failures: u32,
    started: Duration,
    state: State,
}

impl Program {
    pub const fn new(most_failures: Option<u32>) -> Self {
        let state = State::Waiting(Duration::ZERO);
        Self { most_failures, failures: 0, started: Duration::ZERO, state }
    }

    /// When it is to be started, if it is.
    pub fn next_start(&self) -> Option<Duration> {
        match self.state {
            State::Waiting(start) => Some(start),
            State::Running(_) | State::GivenUp => None,
        }
    }

    pub fn is_process(&self, process: u64) -> bool {
        self.state == State::Running(process)
    }

    pub fn note_start(&mut self, process: u64, now: Duration) {
        self.started = now;
        self.state = State::Running(process);
    }

    /// It couldn't be started, or it has ended.
    pub fn note_end(&mut self, now: Duration) {
        let was_running = matches!(self.state, State::Running(_));
        if !was_running {
            self.started = now;
        }
        let was_used = was_running && now.saturating_sub(self.started) >= SHORTEST_USE;
        self.failures = if was_used { 0 } else { self.failures.saturating_add(1) };
        let has_failed = self.most_failures.is_some_and(|most| self.failures >= most);
        self.state = if has_failed {
            State::GivenUp
        } else {
            State::Waiting(now.max(self.started + SHORTEST_PAUSE))
        };
    }

    /// Nothing would change if it was started again.
    pub fn give_up(&mut self) {
        self.state = State::GivenUp;
    }

    pub fn is_given_up(&self) -> bool {
        self.state == State::GivenUp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn seconds(count: u64) -> Duration {
        Duration::from_secs(count)
    }

    #[test]
    fn a_program_is_started_again_but_at_most_once_a_second() {
        let mut program = Program::new(None);
        assert_eq!(program.next_start(), Some(Duration::ZERO));
        program.note_start(7, seconds(5));
        assert!(program.is_process(7) && !program.is_process(8));
        assert_eq!(program.next_start(), None);
        program.note_end(seconds(5));
        assert_eq!(program.next_start(), Some(seconds(6)));
        program.note_start(8, seconds(6));
        program.note_end(seconds(60));
        assert_eq!(program.next_start(), Some(seconds(60)));
        for now in 61..1000 {
            program.note_end(seconds(now));
            assert_eq!(program.next_start(), Some(seconds(now + 1)));
        }
    }

    #[test]
    fn only_failures_in_a_row_end_it_for_good() {
        let mut program = Program::new(Some(3));
        let mut now = Duration::ZERO;
        let mut run = |program: &mut Program, time| {
            program.note_start(1, now);
            now += time;
            program.note_end(now);
            program.is_given_up()
        };
        let short = SHORTEST_USE - Duration::from_nanos(1);
        for time in [short, short, SHORTEST_USE, short, short] {
            assert!(!run(&mut program, time));
        }
        assert!(run(&mut program, Duration::ZERO));
        assert_eq!(program.next_start(), None);
    }

    #[test]
    fn a_program_that_has_nothing_to_do_stays_ended() {
        let mut program = Program::new(None);
        program.note_start(1, Duration::ZERO);
        program.give_up();
        assert!(program.is_given_up() && !program.is_process(1));
        assert_eq!(program.next_start(), None);
    }
}
