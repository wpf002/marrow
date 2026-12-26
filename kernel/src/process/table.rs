//! Which processes there are, who may wait for them, and who may end them.

use super::ProcessName;
use super::foreground::Foreground;
use super::name::FileName;
use crate::descriptors::Descriptors;
use abi::limits::{CHILDREN, PROCESSES};
use abi::{ExitStatus, ProcessState, RawProcessEntry};
use core::fmt;

/// Entries that only `init` and the first processes of the sessions can use, so that the user's shell
/// can still start something when its programs have filled the rest.
const RESERVED: usize = 8;

/// Never zero, and never given to another process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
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

/// The processes that Ctrl+C ends together. Named by the first one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    /// That of the parent. A child of the kernel starts one instead.
    OfParent,
    New,
    /// That of a child that the parent hasn't waited for.
    OfChild(ProcessId),
}

/// How a new process relates to the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Relations {
    pub parent: Parent,
    pub group: Group,
    /// Whether its group gets the terminal's foreground.
    pub takes_foreground: bool,
    /// Whether it becomes the process that adopts all others.
    pub is_init: bool,
}

impl Relations {
    /// A child in the group of its parent.
    pub const fn child_of(parent: Parent) -> Self {
        Self { parent, group: Group::OfParent, takes_foreground: false, is_init: false }
    }
}

/// Why there can't be another process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    LimitReached,
    /// The parent can't put the child into this group or into the foreground.
    NotPermitted,
    /// The parent is to end.
    ParentEnds,
    /// The user has ended the group that the child was to join.
    GroupInterrupted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildState {
    /// It never was a child of the one who asks, or it was waited for.
    Unknown,
    Running,
    Ended(ExitStatus),
}

/// What the children of a process do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Children {
    None,
    AllRunning,
    /// This one can be waited for.
    Ended(ProcessId, ExitStatus),
}

/// What a process gets when it starts to run.
pub struct Resources<Space, Thread> {
    pub space: Space,
    /// Pages of its memory that the program can use.
    pub pages: u64,
    pub thread: Thread,
    pub descriptors: Descriptors,
}

struct Process<Space, Thread> {
    id: ProcessId,
    name: FileName,
    /// `None` once the parent has ended and nobody has adopted the process.
    parent: Option<Parent>,
    is_adopted: bool,
    /// The first process of the group.
    group: ProcessId,
    /// The first process of the session, which `init` or the kernel started.
    session: ProcessId,
    takes_foreground: bool,
    /// `None` until the start, while the process changes it, and after the end.
    space: Option<Space>,
    pages: u64,
    /// `None` until the start.
    thread: Option<Thread>,
    /// Empty until the start and after the end.
    descriptors: Descriptors,
    /// How somebody wants the process to end. Stays as it is once set.
    ordered_end: Option<ExitStatus>,
    /// `None` until the end.
    status: Option<ExitStatus>,
}

impl<Space, Thread> Process<Space, Thread> {
    fn is_running(&self) -> bool {
        self.status.is_none()
    }

    fn is_first_of_session(&self) -> bool {
        self.id == self.session
    }
}

pub struct ProcessTable<Space, Thread> {
    entries: [Option<Process<Space, Thread>>; PROCESSES],
    last_id: u64,
    init: Option<ProcessId>,
    foreground: Foreground,
}

impl<Space, Thread> ProcessTable<Space, Thread> {
    pub const EMPTY: Self = Self {
        entries: [const { None }; PROCESSES],
        last_id: 0,
        init: None,
        foreground: Foreground::EMPTY,
    };

    /// Adds a process that [`Self::start`] or [`Self::cancel`] must follow.
    pub fn reserve(&mut self, relations: Relations, name: &str) -> Result<ProcessId, Refusal> {
        self.check(relations)?;
        let id = ProcessId(self.last_id + 1);
        let parent = match relations.parent {
            Parent::Kernel => None,
            Parent::Process(parent) => Some(self.get(parent)),
        };
        let group = match (relations.group, parent) {
            (Group::OfChild(group), _) => group,
            (Group::OfParent, Some(parent)) => parent.group,
            (Group::OfParent, None) | (Group::New, _) => id,
        };
        let session = match parent {
            Some(parent) if Some(parent.id) != self.init => parent.session,
            _ => id,
        };
        let process = Process {
            id,
            name: FileName::new(name),
            parent: Some(relations.parent),
            is_adopted: false,
            group,
            session,
            takes_foreground: relations.takes_foreground,
            space: None,
            pages: 0,
            thread: None,
            descriptors: Descriptors::EMPTY,
            ordered_end: None,
            status: None,
        };
        let free = self.entries.iter_mut().find(|entry| entry.is_none());
        *free.ok_or(Refusal::LimitReached)? = Some(process);
        self.last_id = id.0;
        if relations.is_init {
            self.init = Some(id);
        }
        Ok(id)
    }

    fn check(&self, relations: Relations) -> Result<(), Refusal> {
        let free = self.entries.iter().filter(|entry| entry.is_none()).count();
        let Parent::Process(parent) = relations.parent else {
            return if free > 0 { Ok(()) } else { Err(Refusal::LimitReached) };
        };
        let parent = self.get(parent);
        if parent.ordered_end.is_some() {
            return Err(Refusal::ParentEnds);
        }
        let mut children = self.children(relations.parent);
        if let Group::OfChild(group) = relations.group
            && !children.any(|child| child.group == group)
        {
            return Err(Refusal::NotPermitted);
        }
        if let Group::OfChild(group) = relations.group
            && self.children(relations.parent).any(|child| {
                child.group == group && child.ordered_end == Some(ExitStatus::Interrupted)
            })
        {
            return Err(Refusal::GroupInterrupted);
        }
        self.check_foreground(relations)?;
        let child_count = self.children(relations.parent).filter(|child| !child.is_adopted).count();
        let is_full = free <= if self.has_reserve(parent.id) { 0 } else { RESERVED };
        if is_full || child_count >= CHILDREN { Err(Refusal::LimitReached) } else { Ok(()) }
    }

    /// Whether the process can use what is kept back for `init` and the shells.
    pub fn has_reserve(&self, id: ProcessId) -> bool {
        Some(id) == self.init || self.get(id).is_first_of_session()
    }

    fn check_foreground(&self, relations: Relations) -> Result<(), Refusal> {
        let may_take = match relations.parent {
            Parent::Kernel => true,
            Parent::Process(id) => {
                Some(id) == self.init || self.foreground.can_be_moved_by(self.get(id).group)
            }
        };
        if relations.takes_foreground && !may_take { Err(Refusal::NotPermitted) } else { Ok(()) }
    }

    fn children(&self, parent: Parent) -> impl Iterator<Item = &Process<Space, Thread>> {
        self.processes().filter(move |process| process.parent == Some(parent))
    }

    /// Gives a new process what it needs. Its group gets the foreground now if it was to. Returns the
    /// thread if the process has been told to end already.
    pub fn start(&mut self, id: ProcessId, resources: Resources<Space, Thread>) -> Option<&Thread> {
        let process = self.get_mut(id);
        process.space = Some(resources.space);
        process.pages = resources.pages;
        process.thread = Some(resources.thread);
        process.descriptors = resources.descriptors;
        if process.takes_foreground {
            let (group, parent) = (process.group, process.parent);
            let parent_group = match parent {
                Some(Parent::Process(parent)) => Some(self.get(parent).group),
                Some(Parent::Kernel) | None => None,
            };
            self.foreground.give(group, parent_group);
        }
        let process = self.get(id);
        process.thread.as_ref().filter(|_| process.ordered_end.is_some())
    }

    /// Whether [`Self::start`] can still put the process into the foreground.
    pub fn can_start(&self, id: ProcessId) -> bool {
        let process = self.get(id);
        let Some(parent) = process.parent else { return true };
        let relations =
            Relations { takes_foreground: process.takes_foreground, ..Relations::child_of(parent) };
        self.check_foreground(relations).is_ok()
    }

    pub fn cancel(&mut self, id: ProcessId) {
        self.remove(|process| process.id == id);
        if self.init == Some(id) {
            self.init = None;
        }
        self.update_foreground();
    }

    pub fn name(&self, id: ProcessId) -> ProcessName {
        ProcessName::new(self.get(id).name.as_bytes())
    }

    pub fn group(&self, id: ProcessId) -> ProcessId {
        self.get(id).group
    }

    /// Lends the process its memory until [`Self::return_space`], or for good if it has ended.
    pub fn take_space(&mut self, id: ProcessId) -> Space {
        self.get_mut(id).space.take().expect("only its own thread uses the memory of a process")
    }

    pub fn return_space(&mut self, id: ProcessId, space: Space, pages: u64) {
        let process = self.get_mut(id);
        process.space = Some(space);
        process.pages = pages;
    }

    pub fn descriptors(&mut self, id: ProcessId) -> &mut Descriptors {
        &mut self.get_mut(id).descriptors
    }

    /// Tells a running process to end with `status`, unless it was told before, and passes its thread
    /// to `interrupt`. One without a thread hears of it from [`Self::start`].
    pub fn order_end(
        &mut self,
        id: ProcessId,
        status: ExitStatus,
        interrupt: impl FnMut(&Thread),
    ) -> bool {
        self.order_ends(|process| process.id == id, status, interrupt)
    }

    /// Returns whether any running process matches.
    fn order_ends(
        &mut self,
        matches: impl Fn(&Process<Space, Thread>) -> bool,
        status: ExitStatus,
        mut interrupt: impl FnMut(&Thread),
    ) -> bool {
        let mut has_any = false;
        for process in self.entries.iter_mut().flatten() {
            if process.is_running() && matches(process) {
                process.ordered_end.get_or_insert(status);
                process.thread.iter().for_each(&mut interrupt);
                has_any = true;
            }
        }
        has_any
    }

    pub fn ordered_end(&self, id: ProcessId) -> Option<ExitStatus> {
        self.get(id).ordered_end
    }

    /// Whether `caller` may end `target`, which is `None` if that doesn't run.
    pub fn may_end(&self, caller: ProcessId, target: ProcessId) -> Option<bool> {
        let target = self.running().find(|process| process.id == target)?;
        let is_other_shell = target.is_first_of_session() && target.id != caller;
        let is_in_session = target.session == self.get(caller).session && !is_other_shell;
        Some(Some(target.id) != self.init && (Some(caller) == self.init || is_in_session))
    }

    pub fn is_in_foreground(&self, group: ProcessId) -> bool {
        self.foreground.group() == Some(group)
    }

    /// What Ctrl+C does: ends the processes in the foreground, unless the first one of a session is
    /// among them. Returns whether it ended any.
    pub fn interrupt_group(&mut self, interrupt: impl FnMut(&Thread)) -> bool {
        let Some(group) = self.foreground.group() else { return false };
        if self.running().any(|process| process.group == group && process.is_first_of_session()) {
            return false;
        }
        self.order_ends(|process| process.group == group, ExitStatus::Interrupted, interrupt)
    }

    /// What Ctrl+\\ does: ends all processes of the session in the foreground except the first one.
    /// Returns whether it ended any.
    pub fn interrupt_session(&mut self, interrupt: impl FnMut(&Thread)) -> bool {
        let front = self.running().find(|process| self.is_in_foreground(process.group));
        let Some(session) = front.map(|process| process.session) else { return false };
        let is_ended = |process: &Process<Space, Thread>| {
            process.session == session && !process.is_first_of_session()
        };
        self.order_ends(is_ended, ExitStatus::Interrupted, interrupt)
    }

    /// Ends what is left of a session whose first process is about to finish, because nobody else could
    /// end it any more. Without `init` there are no sessions.
    pub fn end_session_of(&mut self, id: ProcessId, interrupt: impl FnMut(&Thread)) {
        if self.init.is_none() || self.init == Some(id) || !self.get(id).is_first_of_session() {
            return;
        }
        let is_left = |process: &Process<Space, Thread>| process.session == id && process.id != id;
        self.order_ends(is_left, ExitStatus::Terminated, interrupt);
    }

    /// Records the end of a process, whose descriptors must have been closed. Drops it if nobody can
    /// wait for it. `init` adopts its running children. But if a child has ended that wasn't waited
    /// for, only drops that child and returns its thread. Then the caller must wait for the thread and
    /// call this again.
    pub fn finish(&mut self, id: ProcessId, status: ExitStatus) -> Option<Thread> {
        let as_parent = Some(Parent::Process(id));
        let ended_child =
            self.remove(|process| process.parent == as_parent && !process.is_running());
        if let Some(child) = ended_child {
            return child.thread;
        }
        if self.init == Some(id) {
            self.init = None;
        }
        let adopter = self.init.map(Parent::Process);
        for process in self.entries.iter_mut().flatten() {
            if process.parent == as_parent {
                process.parent = adopter;
                process.is_adopted = true;
            }
        }
        let process = self.get_mut(id);
        process.status = Some(status);
        process.pages = 0;
        self.remove(|process| process.id == id && process.parent.is_none());
        self.update_foreground();
        None
    }

    /// Takes groups out of the foreground whose starter has nobody left to wait for. What such a group
    /// has left behind runs on in the background.
    fn update_foreground(&mut self) {
        let Self { entries, foreground, .. } = self;
        let group_of = |parent: Option<Parent>| {
            let Some(Parent::Process(parent)) = parent else { return None };
            entries.iter().flatten().find(|process| process.id == parent).map(|found| found.group)
        };
        foreground.keep(|group| {
            entries.iter().flatten().any(|process| {
                process.group == group
                    && process.is_running()
                    && !process.is_adopted
                    && group_of(process.parent) != Some(group)
            })
        });
    }

    pub fn child_state(&self, parent: Parent, child: ProcessId) -> ChildState {
        match self.children(parent).find(|process| process.id == child) {
            Some(process) => process.status.map_or(ChildState::Running, ChildState::Ended),
            None => ChildState::Unknown,
        }
    }

    pub fn children_state(&self, parent: Parent) -> Children {
        let ended = self.children(parent).find_map(|child| Some((child.id, child.status?)));
        match ended {
            Some((child, status)) => Children::Ended(child, status),
            None if self.children(parent).next().is_some() => Children::AllRunning,
            None => Children::None,
        }
    }

    /// Drops a child that has ended and returns its thread, which may still be about to finish.
    /// `None` if there is no such child.
    pub fn release(&mut self, parent: Parent, child: ProcessId) -> Option<Thread> {
        self.remove(|process| {
            process.id == child && process.parent == Some(parent) && !process.is_running()
        })?
        .thread
    }

    /// Describes the process with the lowest id above `id`.
    pub fn next_after(&self, id: u64) -> Option<RawProcessEntry> {
        let next = self.processes().filter(|process| process.id.0 > id);
        let process = next.min_by_key(|process| process.id)?;
        let state = if process.is_running() { ProcessState::Running } else { ProcessState::Ended };
        let mut entry = RawProcessEntry {
            id: process.id.0,
            parent: match process.parent {
                Some(Parent::Process(parent)) => parent.0,
                Some(Parent::Kernel) | None => 0,
            },
            group: process.group.0,
            pages: process.pages,
            state: state as u32,
            ..RawProcessEntry::EMPTY
        };
        let name = process.name.as_bytes();
        entry.name[..name.len()].copy_from_slice(name);
        entry.name_length = name.len() as u32;
        Some(entry)
    }

    pub fn count(&self) -> usize {
        self.processes().count()
    }

    fn processes(&self) -> impl Iterator<Item = &Process<Space, Thread>> {
        self.entries.iter().flatten()
    }

    fn running(&self) -> impl Iterator<Item = &Process<Space, Thread>> {
        self.processes().filter(|process| process.is_running())
    }

    fn get(&self, id: ProcessId) -> &Process<Space, Thread> {
        self.processes().find(|process| process.id == id).expect("a running process has an entry")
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
mod tests;
