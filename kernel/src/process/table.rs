//! Which processes there are, and who may wait for them.

use super::ProcessName;
use crate::fs::open_files::OpenFiles;
use abi::ExitStatus;
use abi::limits::CHILDREN;
use core::fmt;
use marrowfs::NodeId;

/// Processes in total, counting those that nobody has waited for.
pub const CAPACITY: usize = 64;

/// Never zero, and never given to another process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessId(u64);

impl ProcessId {
    /// For a number that a program names, which need not be an id at all.
    pub const fn from_number(number: u64) -> Self {
        Self(number)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for ProcessId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

/// Who started a process and can wait for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parent {
    Kernel,
    Process(ProcessId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildState {
    /// It never was a child of the one who asks, or it was waited for.
    Unknown,
    Running,
    Ended(ExitStatus),
}

struct Process<Space, Thread> {
    id: ProcessId,
    name: ProcessName,
    /// `None` once the parent has ended.
    parent: Option<Parent>,
    /// `None` until the start, while the process changes it, and after the end.
    space: Option<Space>,
    /// `None` until the start.
    thread: Option<Thread>,
    /// Empty after the end.
    open_files: OpenFiles,
    /// `None` until the end.
    status: Option<ExitStatus>,
}

pub struct ProcessTable<Space, Thread> {
    entries: [Option<Process<Space, Thread>>; CAPACITY],
    last_id: u64,
}

impl<Space, Thread> ProcessTable<Space, Thread> {
    pub const EMPTY: Self = Self { entries: [const { None }; CAPACITY], last_id: 0 };

    /// Adds a process that [`Self::start`] or [`Self::cancel`] must follow. `None` if the table is
    /// full or the parent has too many children.
    pub fn reserve(&mut self, parent: Parent, name: ProcessName) -> Option<ProcessId> {
        let has_room = match parent {
            Parent::Kernel => true,
            Parent::Process(_) => self.child_count(parent) < CHILDREN,
        };
        let free = self.entries.iter_mut().find(|entry| entry.is_none()).filter(|_| has_room)?;
        self.last_id += 1;
        let id = ProcessId(self.last_id);
        *free = Some(Process {
            id,
            name,
            parent: Some(parent),
            space: None,
            thread: None,
            open_files: OpenFiles::EMPTY,
            status: None,
        });
        Some(id)
    }

    fn child_count(&self, parent: Parent) -> usize {
        self.entries.iter().flatten().filter(|process| process.parent == Some(parent)).count()
    }

    pub fn start(&mut self, id: ProcessId, space: Space, thread: Thread) {
        let process = self.get_mut(id);
        process.space = Some(space);
        process.thread = Some(thread);
    }

    pub fn cancel(&mut self, id: ProcessId) {
        self.remove(|process| process.id == id);
    }

    pub fn name(&self, id: ProcessId) -> ProcessName {
        let process = self.entries.iter().flatten().find(|process| process.id == id);
        process.expect("a running process has an entry").name
    }

    /// Lends the process its memory until [`Self::return_space`], or for good if it has ended.
    pub fn take_space(&mut self, id: ProcessId) -> Space {
        self.get_mut(id).space.take().expect("only its own thread uses the memory of a process")
    }

    pub fn return_space(&mut self, id: ProcessId, space: Space) {
        self.get_mut(id).space = Some(space);
    }

    pub fn open_files(&mut self, id: ProcessId) -> &mut OpenFiles {
        &mut self.get_mut(id).open_files
    }

    /// Whether any process has the file or directory open.
    pub fn is_open(&self, node: NodeId) -> bool {
        self.entries.iter().flatten().any(|process| process.open_files.contains(node))
    }

    /// Records the end of a process and closes its files. Drops it if nobody can wait for it, and
    /// makes its running children orphans. But if a child has ended that wasn't waited for, only
    /// drops that child and returns its thread. Then the caller must wait for the thread and call
    /// this again.
    pub fn finish(&mut self, id: ProcessId, status: ExitStatus) -> Option<Thread> {
        let as_parent = Some(Parent::Process(id));
        let ended_child =
            self.remove(|process| process.parent == as_parent && process.status.is_some());
        if let Some(child) = ended_child {
            return child.thread;
        }
        for process in self.entries.iter_mut().flatten() {
            if process.parent == as_parent {
                process.parent = None;
            }
        }
        let process = self.get_mut(id);
        process.status = Some(status);
        process.open_files = OpenFiles::EMPTY;
        self.remove(|process| process.id == id && process.parent.is_none());
        None
    }

    pub fn child_state(&self, parent: Parent, child: ProcessId) -> ChildState {
        let process = self.entries.iter().flatten().find(|process| process.id == child);
        match process.filter(|process| process.parent == Some(parent)) {
            Some(process) => process.status.map_or(ChildState::Running, ChildState::Ended),
            None => ChildState::Unknown,
        }
    }

    /// Drops a child that has ended and returns its thread, which may still be about to finish.
    /// `None` if there is no such child.
    pub fn release(&mut self, parent: Parent, child: ProcessId) -> Option<Thread> {
        self.remove(|process| {
            process.id == child && process.parent == Some(parent) && process.status.is_some()
        })?
        .thread
    }

    pub fn count(&self) -> usize {
        self.entries.iter().flatten().count()
    }

    fn get_mut(&mut self, id: ProcessId) -> &mut Process<Space, Thread> {
        let process = self.entries.iter_mut().flatten().find(|process| process.id == id);
        process.expect("a running process has an entry")
    }

    /// Removes the first process that matches.
    fn remove(
        &mut self,
        matches: impl Fn(&Process<Space, Thread>) -> bool,
    ) -> Option<Process<Space, Thread>> {
        self.entries.iter_mut().find(|entry| entry.as_ref().is_some_and(&matches))?.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::path::Path;
    use crate::fs::test_disk::TestDisk;
    use abi::OpenFlags;

    const DONE: ExitStatus = ExitStatus::Exited(7);
    const NAME: ProcessName = ProcessName::EMPTY;

    /// Threads are named by the number of their process.
    fn start(table: &mut ProcessTable<(), u64>, parent: Parent) -> ProcessId {
        let id = table.reserve(parent, NAME).unwrap();
        table.start(id, (), id.get());
        id
    }

    #[test]
    fn a_child_can_be_waited_for_once_and_only_by_its_parent() {
        let mut table = ProcessTable::EMPTY;
        let parent = start(&mut table, Parent::Kernel);
        let child = start(&mut table, Parent::Process(parent));
        let as_parent = Parent::Process(parent);
        assert_eq!(table.child_state(as_parent, child), ChildState::Running);
        assert_eq!(table.release(as_parent, child), None, "it still runs");
        assert_eq!(table.finish(child, DONE), None);
        assert_eq!(table.child_state(as_parent, child), ChildState::Ended(DONE));
        for other in [Parent::Kernel, Parent::Process(child)] {
            assert_eq!(table.child_state(other, child), ChildState::Unknown);
            assert_eq!(table.release(other, child), None);
        }
        assert_eq!(table.release(as_parent, child), Some(child.get()));
        assert_eq!(table.child_state(as_parent, child), ChildState::Unknown);
        assert_eq!(table.release(as_parent, child), None);
        assert_eq!(table.count(), 1);
    }

    #[test]
    fn a_process_that_ends_drops_ended_children_and_orphans_running_ones() {
        let mut table = ProcessTable::EMPTY;
        let parent = start(&mut table, Parent::Kernel);
        let as_parent = Parent::Process(parent);
        let [first, second, running] = [(); 3].map(|()| start(&mut table, as_parent));
        for child in [first, second] {
            assert_eq!(table.finish(child, DONE), None);
        }
        assert_eq!(table.finish(parent, DONE), Some(first.get()));
        assert_eq!(table.child_state(Parent::Kernel, parent), ChildState::Running);
        assert_eq!(table.finish(parent, DONE), Some(second.get()));
        assert_eq!(table.finish(parent, DONE), None);
        assert_eq!(table.child_state(Parent::Kernel, parent), ChildState::Ended(DONE));
        assert_eq!(table.count(), 2);
        assert_eq!(table.finish(running, DONE), None);
        assert_eq!(table.count(), 1, "an orphan leaves nothing behind");
    }

    #[test]
    fn files_are_closed_when_a_process_ends_and_not_when_it_is_waited_for() {
        let (_, mut root) = TestDisk::with_filesystem();
        let path = Path::parse(b"/f").unwrap();
        let file = root.open(path, OpenFlags::WRITE | OpenFlags::CREATE).unwrap();
        let mut table = ProcessTable::EMPTY;
        let parent = start(&mut table, Parent::Kernel);
        let [first, second] = [(); 2].map(|()| start(&mut table, Parent::Process(parent)));
        for id in [first, second] {
            assert!(!table.open_files(id).contains(file.node), "children inherit nothing");
            table.open_files(id).insert(file).unwrap();
        }
        table.finish(first, DONE);
        assert!(table.is_open(file.node));
        table.finish(second, DONE);
        assert!(!table.is_open(file.node));
        assert_eq!(table.count(), 3, "nobody has waited yet");
    }

    #[test]
    fn only_processes_have_a_limit_of_children() {
        let mut table: ProcessTable<(), u64> = ProcessTable::EMPTY;
        let parent = start(&mut table, Parent::Kernel);
        let as_parent = Parent::Process(parent);
        let children: Vec<_> = (0..CHILDREN).map(|_| start(&mut table, as_parent)).collect();
        assert_eq!(table.reserve(as_parent, NAME), None);
        table.finish(children[0], DONE);
        assert_eq!(table.reserve(as_parent, NAME), None, "it wasn't waited for");
        table.release(as_parent, children[0]);
        let next = table.reserve(as_parent, NAME).unwrap();
        table.cancel(next);
        while table.count() < CAPACITY {
            start(&mut table, Parent::Kernel);
        }
        assert_eq!(table.reserve(as_parent, NAME), None);
        assert_eq!(table.reserve(Parent::Kernel, NAME), None);
    }

    #[test]
    fn ids_start_at_one_and_are_never_used_again() {
        let mut table: ProcessTable<(), u64> = ProcessTable::EMPTY;
        for expected in 1..200 {
            let id = table.reserve(Parent::Kernel, NAME).unwrap();
            assert_eq!(id.get(), expected);
            table.cancel(id);
        }
        assert_eq!(table.count(), 0);
    }
}
