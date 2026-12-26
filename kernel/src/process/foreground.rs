//! Which group of processes has the terminal.

use super::ProcessId;
use abi::limits::PROCESSES;

/// Every group has a running process. Only the one on top can be there a second time.
const CAPACITY: usize = PROCESSES + 1;

/// The group in the foreground, and below it those that it goes back to one after another.
pub struct Foreground {
    groups: [Option<ProcessId>; CAPACITY],
    count: usize,
}

impl Foreground {
    pub const EMPTY: Self = Self { groups: [None; CAPACITY], count: 0 };

    pub fn group(&self) -> Option<ProcessId> {
        self.groups[..self.count].last().copied().flatten()
    }

    /// Whether a process of `group` can give the foreground to another group.
    pub fn can_be_moved_by(&self, group: ProcessId) -> bool {
        self.groups[..self.count].iter().rev().take(2).any(|entry| *entry == Some(group))
    }

    /// Puts `group` into the foreground. It goes back to `parent_group`, or to nobody.
    pub fn give(&mut self, group: ProcessId, parent_group: Option<ProcessId>) {
        if self.group() == Some(group) {
            return;
        }
        let parent = self.groups[..self.count].iter().position(|entry| *entry == parent_group);
        self.count = parent.map_or(0, |index| index + 1);
        if parent.is_none() && parent_group.is_some() {
            self.push(parent_group);
        }
        if parent_group != Some(group) {
            self.push(Some(group));
        }
    }

    fn push(&mut self, group: Option<ProcessId>) {
        self.groups[self.count] = group;
        self.count += 1;
    }

    /// Drops all groups that have no running process.
    pub fn keep(&mut self, is_running: impl Fn(ProcessId) -> bool) {
        let mut kept = 0;
        for index in 0..self.count {
            if self.groups[index].is_some_and(&is_running) {
                self.groups[kept] = self.groups[index];
                kept += 1;
            }
        }
        self.count = kept;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INIT: ProcessId = ProcessId::from_number(1);
    const SHELL: ProcessId = ProcessId::from_number(2);
    const FIRST: ProcessId = ProcessId::from_number(3);
    const SECOND: ProcessId = ProcessId::from_number(4);

    fn with_shell() -> Foreground {
        let mut foreground = Foreground::EMPTY;
        foreground.give(INIT, None);
        foreground.give(SHELL, Some(INIT));
        foreground
    }

    #[test]
    fn it_goes_back_to_the_group_that_gave_it() {
        let mut foreground = with_shell();
        foreground.give(FIRST, Some(SHELL));
        foreground.give(FIRST, Some(SHELL));
        assert_eq!(foreground.group(), Some(FIRST));
        foreground.keep(|_| true);
        assert_eq!(foreground.group(), Some(FIRST));
        foreground.keep(|group| group != FIRST);
        assert_eq!(foreground.group(), Some(SHELL));
        foreground.keep(|group| group != SHELL);
        assert_eq!(foreground.group(), Some(INIT));
        foreground.keep(|_| false);
        assert_eq!(foreground.group(), None);
    }

    #[test]
    fn a_group_that_ends_before_the_one_above_it_is_skipped() {
        let mut foreground = with_shell();
        foreground.give(FIRST, Some(SHELL));
        foreground.give(SECOND, Some(FIRST));
        foreground.keep(|group| group != FIRST);
        assert_eq!(foreground.group(), Some(SECOND));
        foreground.keep(|group| group != SECOND);
        assert_eq!(foreground.group(), Some(SHELL));
    }

    #[test]
    fn only_the_top_two_groups_can_move_it() {
        let mut foreground = with_shell();
        foreground.give(FIRST, Some(SHELL));
        assert!(foreground.can_be_moved_by(FIRST) && foreground.can_be_moved_by(SHELL));
        assert!(!foreground.can_be_moved_by(INIT) && !foreground.can_be_moved_by(SECOND));
        assert!(!Foreground::EMPTY.can_be_moved_by(FIRST));
    }

    #[test]
    fn the_shell_can_replace_the_group_in_front() {
        let mut foreground = with_shell();
        foreground.give(FIRST, Some(SHELL));
        foreground.give(SECOND, Some(SHELL));
        assert_eq!(foreground.group(), Some(SECOND));
        assert!(!foreground.can_be_moved_by(FIRST), "that one is in the background now");
        foreground.keep(|group| group != SECOND);
        assert_eq!(foreground.group(), Some(SHELL));
        foreground.give(FIRST, Some(INIT));
        assert!(!foreground.can_be_moved_by(SHELL), "init has started something instead");
        foreground.give(INIT, Some(INIT));
        assert_eq!(foreground.group(), Some(INIT));
    }
}
