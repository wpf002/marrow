//! Starting processes, ending them and waiting for them.
//!
//! The memory of a process is in its table entry. Its thread takes it out to change it, so that the
//! table isn't locked meanwhile. An address space is freed by its own thread after that has gone back
//! to the kernel's page tables.

use super::log_lines::Killed;
use super::table::{
    ChildState, Children, Identity, Parent, ProcessTable, Refusal, Relations, Resources,
};
use super::{ProcessId, ProcessName};
use crate::arch::exception::ExceptionFrame;
use crate::arch::{self, user};
use crate::descriptors::{self, Descriptor, Descriptors};
use crate::fs::path::Path;
use crate::memory::user_space::{OutOfMemory, UserSpace};
use crate::sync::{SpinLock, ThreadLock};
use crate::task::sleep_lock::SleepLock;
use crate::task::{self, Interrupted, JoinHandle, WaitQueue, notify_pollers};
use crate::terminal::{self, Side, TerminalId};
use crate::{fs, info, memory, programs};
use abi::layout::{ARGUMENTS_START, IMAGE_END, IMAGE_START, PAGE_SIZE, STACK_TOP};
use abi::limits::IMAGE_PAGES;
use abi::{Error, ExitStatus, RawProcessEntry, SYSTEM_USER};
use core::time::Duration;
use core::{fmt, mem};
use elf::{ElfError, Image};

/// An executable has its headers in the first page. After them, each page of its segments takes at
/// most a page of the file.
const LARGEST_FILE: u64 = (1 + IMAGE_PAGES) * PAGE_SIZE;
const THREAD_NAME: &str = "program";

static PROCESSES: SpinLock<ProcessTable<UserSpace, JoinHandle>> =
    SpinLock::new(ProcessTable::EMPTY);
/// Threads that wait for the end of any process.
static ENDINGS: WaitQueue = WaitQueue::new();
/// Keeps a new thread from running before the table has its handle.
static STARTING: ThreadLock<()> = ThreadLock::new(());
/// Only one file at a time is in the memory of the kernel.
static LOADING: SleepLock<()> = SleepLock::new(());

/// What a program finds when it starts.
#[derive(Clone, Copy)]
pub enum Argument<'a> {
    /// In the first register.
    Number(u64),
    /// In memory of its own. Not empty, and at most [`abi::limits::ARGUMENT_BYTES`] long.
    Block(&'a [u8]),
}

/// How a program is started.
#[derive(Clone, Copy)]
pub struct Setup<'a> {
    pub relations: Relations,
    /// Its descriptors 0, 1 and 2. The caller keeps its references.
    pub descriptors: [Option<Descriptor>; 3],
    pub argument: Argument<'a>,
    /// Runs in the new process before its program, so what it logs comes before all that the
    /// program causes.
    pub before_program: fn(ProcessId),
}

/// For [`Setup::before_program`].
pub fn do_nothing(_: ProcessId) {}

impl Setup<'_> {
    /// Without descriptors, and in the group of the parent.
    pub const fn simple(parent: Parent, argument: u64) -> Self {
        Self {
            relations: Relations::child_of(parent),
            descriptors: [None; 3],
            argument: Argument::Number(argument),
            before_program: do_nothing,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnError {
    NoSuchProgram,
    /// The file with the program can't be read.
    File(Error),
    Executable(ElfError),
    TooManyPages,
    /// There are too many processes, or the parent has too many children.
    LimitReached,
    OutOfMemory,
    /// The parent can't use this group or the foreground.
    NotPermitted,
    /// The parent is to end.
    ParentEnds,
    /// The user has ended the group that the child was to join.
    GroupInterrupted,
    /// Nobody shows the terminal of the child any more.
    TerminalClosed,
}

impl fmt::Display for SpawnError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSuchProgram => write!(formatter, "there is no program with this name"),
            Self::File(Error::NoFilesystem) => write!(formatter, "there is no root filesystem"),
            Self::File(Error::NotFound) => write!(formatter, "the file doesn't exist"),
            Self::File(error) => write!(formatter, "can't read the file: {error:?}"),
            Self::Executable(error) => write!(formatter, "{error}"),
            Self::TooManyPages => write!(formatter, "the program needs too many pages"),
            Self::LimitReached => write!(formatter, "there are too many processes"),
            Self::OutOfMemory => write!(formatter, "not enough free memory"),
            Self::NotPermitted => write!(formatter, "the parent may not use this group"),
            Self::ParentEnds => write!(formatter, "the parent ends"),
            Self::GroupInterrupted => write!(formatter, "the user has ended the group"),
            Self::TerminalClosed => write!(formatter, "the terminal was closed"),
        }
    }
}

impl From<OutOfMemory> for SpawnError {
    fn from(OutOfMemory: OutOfMemory) -> Self {
        Self::OutOfMemory
    }
}

impl From<Refusal> for SpawnError {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::LimitReached => Self::LimitReached,
            Refusal::NotPermitted => Self::NotPermitted,
            Refusal::ParentEnds => Self::ParentEnds,
            Refusal::GroupInterrupted => Self::GroupInterrupted,
        }
    }
}

/// Starts a program of the kernel image as a child of the kernel.
#[cfg(feature = "guest-tests")]
pub fn spawn(program: &str, argument: u64) -> Result<ProcessId, SpawnError> {
    spawn_embedded(program, &Setup::simple(Parent::Kernel, argument))
}

/// Starts an executable from memory as a child of the kernel. `file` isn't used after the return.
#[cfg(feature = "guest-tests")]
pub fn spawn_image(name: &str, file: &[u8], argument: u64) -> Result<ProcessId, SpawnError> {
    spawn_executable(name, file, &Setup::simple(Parent::Kernel, argument))
}

/// Starts the executable in a file of the root filesystem.
pub fn spawn_file(path: Path, setup: &Setup) -> Result<ProcessId, SpawnError> {
    let _loading = LOADING.lock();
    let user = match setup.relations.parent {
        Parent::Kernel => SYSTEM_USER,
        Parent::Process(parent) => PROCESSES.lock().identity_of(parent).user,
    };
    let program = fs::with_root(|root| {
        root.read_program(user, path, LARGEST_FILE as usize, memory::allocate_for_program)
    });
    let program = program.map_err(SpawnError::File)?;
    let name = path.split_last().map_or("", |(_, name)| name.as_str());
    let relations = Relations { runs_as: program.runs_as, ..setup.relations };
    spawn_executable(name, &program.contents, &Setup { relations, ..*setup })
}

/// Starts a program of the kernel image.
pub fn spawn_embedded(program: &str, setup: &Setup) -> Result<ProcessId, SpawnError> {
    let program = programs::find(program).ok_or(SpawnError::NoSuchProgram)?;
    spawn_executable(program.name, program.file, setup)
}

fn spawn_executable(name: &str, file: &[u8], setup: &Setup) -> Result<ProcessId, SpawnError> {
    let image = Image::parse(file, IMAGE_START..IMAGE_END).map_err(SpawnError::Executable)?;
    let page_count: u64 =
        image.segments().iter().map(|segment| segment.mapped_size() / PAGE_SIZE).sum();
    if page_count > IMAGE_PAGES {
        return Err(SpawnError::TooManyPages);
    }
    let id = PROCESSES.lock().reserve(setup.relations, name)?;
    start(id, &image, setup).inspect_err(|_| PROCESSES.lock().cancel(id))?;
    Ok(id)
}

fn start(id: ProcessId, image: &Image, setup: &Setup) -> Result<(), SpawnError> {
    let mut space = UserSpace::new()?;
    space.load(image)?;
    let registers = match setup.argument {
        Argument::Number(number) => [number, 0],
        Argument::Block(block) => {
            space.load_arguments(block)?;
            [ARGUMENTS_START, block.len() as u64]
        }
    };
    let (root, entry) = (space.root(), image.entry);
    let _starting = STARTING.lock();
    // Nobody else runs until the lock is released, so the answer stays true.
    if !PROCESSES.lock().can_start(id) {
        return Err(SpawnError::NotPermitted);
    }
    let terminal = PROCESSES.lock().terminal(id);
    if !terminal::is_open(terminal) {
        return Err(SpawnError::TerminalClosed);
    }
    let before_program = setup.before_program;
    let thread = task::spawn(THREAD_NAME, move || {
        before_program(id);
        run(id, root, entry, registers);
    })
    .map_err(|_| SpawnError::OutOfMemory)?;
    terminal::retain(terminal, Side::Process);
    setup.descriptors.into_iter().flatten().for_each(descriptors::retain);
    let resources = Resources {
        pages: space.page_count(),
        space,
        thread,
        descriptors: Descriptors::starting_with(setup.descriptors),
    };
    if let Some(thread) = PROCESSES.lock().start(id, resources) {
        thread.interrupt();
    }
    if setup.relations.takes_foreground {
        let group = PROCESSES.lock().group(id);
        terminal::pass_to(terminal, group);
    }
    Ok(())
}

/// The entry function of a process's thread. Nothing on the stack is dropped.
fn run(id: ProcessId, root: u64, entry: u64, registers: [u64; 2]) {
    // SAFETY: the table entry owns the address space, and `end` detaches the thread before that is
    // freed.
    unsafe { task::attach_process(id.get(), root) };
    arch::disable_interrupts();
    end_if_ordered();
    // SAFETY: the thread belongs to the process now, and leaves its stack to the program's entries
    // into the kernel.
    unsafe { user::enter_program(entry, STACK_TOP, registers) }
}

/// Ends the current process if somebody wants that. Must be called on every way to ring 3, with
/// interrupts masked from here on, and by nothing that has a value to drop.
pub(crate) fn end_if_ordered() {
    if !task::is_interrupted() {
        return;
    }
    let status = PROCESSES.lock().ordered_end(current());
    arch::enable_interrupts();
    end(status.expect("a thread is interrupted only to end its process"));
}

/// The process that the current thread belongs to.
pub(crate) fn current() -> ProcessId {
    let number = task::current_process().expect("only the thread of a process gets here");
    ProcessId::from_number(number)
}

/// The name of the program that the current process runs.
pub(crate) fn current_program() -> ProcessName {
    PROCESSES.lock().name(current())
}

/// The group of the current process.
pub(crate) fn current_group() -> ProcessId {
    PROCESSES.lock().group(current())
}

pub(crate) fn current_identity() -> Identity {
    PROCESSES.lock().identity_of(current())
}

/// The user that the current process runs as.
pub(crate) fn current_user() -> u32 {
    current_identity().user
}

/// The terminal of the current process.
pub(crate) fn current_terminal() -> TerminalId {
    PROCESSES.lock().terminal(current())
}

/// Ends all processes whose terminal this is.
pub(crate) fn end_terminal(terminal: TerminalId) {
    PROCESSES.lock().end_terminal(terminal, JoinHandle::interrupt);
}

/// Lets the current process change its memory.
pub(crate) fn with_current_space<Value>(action: impl FnOnce(&mut UserSpace) -> Value) -> Value {
    let id = current();
    let mut space = PROCESSES.lock().take_space(id);
    let value = action(&mut space);
    let pages = space.page_count();
    PROCESSES.lock().return_space(id, space, pages);
    value
}

/// Lets the current process use its descriptors. `action` must be quick, because interrupts are
/// masked.
pub(crate) fn with_descriptors<Value>(action: impl FnOnce(&mut Descriptors) -> Value) -> Value {
    let id = current();
    action(PROCESSES.lock().descriptors(id))
}

/// Whether the current process can use what is kept back for `init` and the shells.
pub(crate) fn has_reserve() -> bool {
    PROCESSES.lock().has_reserve(current())
}

/// As [`abi::Call::Terminate`].
pub(crate) fn terminate(target: ProcessId) -> Result<(), Error> {
    let caller = current();
    let mut processes = PROCESSES.lock();
    match processes.may_end(caller, target) {
        None => Err(Error::NoSuchProcess),
        Some(false) => Err(Error::NotPermitted),
        Some(true) => {
            processes.order_end(target, ExitStatus::Terminated, JoinHandle::interrupt);
            Ok(())
        }
    }
}

/// Which processes a key of the terminal ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InterruptScope {
    Group,
    Session,
}

/// Ends processes in the foreground. Returns whether there were any that this key can end.
pub(crate) fn interrupt_foreground(terminal: TerminalId, scope: InterruptScope) -> bool {
    let mut processes = PROCESSES.lock();
    match scope {
        InterruptScope::Group => processes.interrupt_group(terminal, JoinHandle::interrupt),
        InterruptScope::Session => processes.interrupt_session(terminal, JoinHandle::interrupt),
    }
}

pub(crate) fn is_in_foreground(terminal: TerminalId, group: ProcessId) -> bool {
    PROCESSES.lock().is_in_foreground(terminal, group)
}

/// Describes the process with the lowest id above `id`.
pub(crate) fn next_after(id: u64) -> Option<RawProcessEntry> {
    PROCESSES.lock().next_after(id)
}

/// Ends the current process.
pub(crate) fn end(status: ExitStatus) -> ! {
    let id = current();
    task::detach_process();
    let open = mem::replace(PROCESSES.lock().descriptors(id), Descriptors::EMPTY);
    open.iter().for_each(descriptors::release);
    let space = PROCESSES.lock().take_space(id);
    drop(space);
    PROCESSES.lock().end_session_of(id, JoinHandle::interrupt);
    let terminal = PROCESSES.lock().terminal(id);
    loop {
        let ended_child = PROCESSES.lock().finish(id, status);
        match ended_child {
            Some(thread) => thread.join(),
            None => break,
        }
    }
    terminal::release(terminal, Side::Process);
    ENDINGS.wake_all();
    // The foreground may have changed.
    notify_pollers();
    task::exit()
}

/// Ends the current process because of an exception in ring 3. Called on the kernel stack of its
/// thread with interrupts masked. `cr2` is the address of a page fault.
pub(crate) fn end_by_exception(frame: &ExceptionFrame, cr2: u64) -> ! {
    arch::enable_interrupts();
    info!("{}", Killed { process: current(), program: current_program(), frame, cr2 });
    end(ExitStatus::Killed { vector: frame.vector as u8 })
}

/// Waits until a child of the kernel has ended and everything it had is free again. `None` if there
/// is no such child, or it was waited for before.
pub fn wait(child: ProcessId) -> Option<ExitStatus> {
    let mut state = ChildState::Unknown;
    ENDINGS.wait_until(|| {
        state = PROCESSES.lock().child_state(Parent::Kernel, child);
        state != ChildState::Running
    });
    let ChildState::Ended(status) = state else { return None };
    release(Parent::Kernel, child).then_some(status)
}

/// Waits until a child of the current process has ended, but keeps it for [`release`].
pub(crate) fn wait_for_end(child: ProcessId) -> Result<ExitStatus, Error> {
    let parent = Parent::Process(current());
    let mut state = ChildState::Unknown;
    let waited = ENDINGS.wait_interruptibly(None, || {
        state = PROCESSES.lock().child_state(parent, child);
        state != ChildState::Running
    });
    waited.map_err(|Interrupted| Error::Interrupted)?;
    match state {
        ChildState::Ended(status) => Ok(status),
        ChildState::Unknown | ChildState::Running => Err(Error::NoSuchChild),
    }
}

/// Waits until any child of the current process has ended, but keeps it for [`release`]. `None` if
/// that takes longer than `timeout`.
pub(crate) fn wait_for_any_end(
    timeout: Option<Duration>,
) -> Result<Option<(ProcessId, ExitStatus)>, Error> {
    let parent = Parent::Process(current());
    let mut state = Children::None;
    let waited = ENDINGS.wait_interruptibly(timeout, || {
        state = PROCESSES.lock().children_state(parent);
        state != Children::AllRunning
    });
    waited.map_err(|Interrupted| Error::Interrupted)?;
    match state {
        Children::None => Err(Error::NoSuchChild),
        Children::AllRunning => Ok(None),
        Children::Ended(child, status) => Ok(Some((child, status))),
    }
}

/// Drops a child that has ended and waits until its thread has gone too. Returns false if there is
/// no such child.
pub(crate) fn release(parent: Parent, child: ProcessId) -> bool {
    let thread = PROCESSES.lock().release(parent, child);
    thread.map(JoinHandle::join).is_some()
}

/// Whether a child of the kernel hasn't ended yet.
#[cfg(feature = "guest-tests")]
pub fn is_running(child: ProcessId) -> bool {
    PROCESSES.lock().child_state(Parent::Kernel, child) == ChildState::Running
}

/// Processes that run or that nobody has waited for.
#[cfg(feature = "guest-tests")]
pub fn count() -> usize {
    PROCESSES.lock().count()
}
