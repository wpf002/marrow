//! Starting processes, ending them and waiting for them.
//!
//! The memory of a process is in its table entry. Its thread takes it out to change it, so that the
//! table isn't locked meanwhile. An address space is freed by its own thread after that has gone back
//! to the kernel's page tables.

use super::ProcessId;
use super::log_lines::Killed;
use super::table::{ChildState, Parent, ProcessTable};
use crate::arch::exception::ExceptionFrame;
use crate::arch::{self, user};
use crate::memory::user_space::{OutOfMemory, UserSpace};
use crate::sync::{SpinLock, ThreadLock};
use crate::task::{self, JoinHandle, WaitQueue};
use crate::{info, programs};
use abi::ExitStatus;
use abi::layout::{IMAGE_END, IMAGE_START, PAGE_SIZE, STACK_TOP};
use abi::limits::IMAGE_PAGES;
use core::fmt;
use elf::{ElfError, Image};

static PROCESSES: SpinLock<ProcessTable<UserSpace, JoinHandle>> =
    SpinLock::new(ProcessTable::EMPTY);
/// Threads that wait for the end of any process.
static ENDINGS: WaitQueue = WaitQueue::new();
/// Keeps a new thread from running before the table has its handle.
static STARTING: ThreadLock<()> = ThreadLock::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnError {
    NoSuchProgram,
    Executable(ElfError),
    TooManyPages,
    /// There are too many processes, or the parent has too many children.
    LimitReached,
    OutOfMemory,
}

impl fmt::Display for SpawnError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSuchProgram => write!(formatter, "there is no program with this name"),
            Self::Executable(error) => write!(formatter, "{error}"),
            Self::TooManyPages => write!(formatter, "the program needs too many pages"),
            Self::LimitReached => write!(formatter, "there are too many processes"),
            Self::OutOfMemory => write!(formatter, "not enough free memory"),
        }
    }
}

impl From<OutOfMemory> for SpawnError {
    fn from(OutOfMemory: OutOfMemory) -> Self {
        Self::OutOfMemory
    }
}

/// Starts a program of the kernel image as a child of the kernel.
pub fn spawn(program: &str, argument: u64) -> Result<ProcessId, SpawnError> {
    spawn_child(Parent::Kernel, program, argument)
}

/// Starts an executable from memory as a child of the kernel. `file` isn't used after the return.
pub fn spawn_image(
    name: &'static str,
    file: &[u8],
    argument: u64,
) -> Result<ProcessId, SpawnError> {
    spawn_file(Parent::Kernel, name, file, argument)
}

pub(crate) fn spawn_child(
    parent: Parent,
    program: &str,
    argument: u64,
) -> Result<ProcessId, SpawnError> {
    let program = programs::find(program).ok_or(SpawnError::NoSuchProgram)?;
    spawn_file(parent, program.name, program.file, argument)
}

fn spawn_file(
    parent: Parent,
    name: &'static str,
    file: &[u8],
    argument: u64,
) -> Result<ProcessId, SpawnError> {
    let image = Image::parse(file, IMAGE_START..IMAGE_END).map_err(SpawnError::Executable)?;
    let page_count: u64 =
        image.segments().iter().map(|segment| segment.mapped_size() / PAGE_SIZE).sum();
    if page_count > IMAGE_PAGES {
        return Err(SpawnError::TooManyPages);
    }
    let id = PROCESSES.lock().reserve(parent, name).ok_or(SpawnError::LimitReached)?;
    start(id, name, &image, argument).inspect_err(|_| PROCESSES.lock().cancel(id))?;
    Ok(id)
}

fn start(
    id: ProcessId,
    name: &'static str,
    image: &Image,
    argument: u64,
) -> Result<(), SpawnError> {
    let mut space = UserSpace::new()?;
    space.load(image)?;
    let (root, entry) = (space.root(), image.entry);
    let _starting = STARTING.lock();
    let thread = task::spawn(name, move || run(id, root, entry, argument))
        .map_err(|_| SpawnError::OutOfMemory)?;
    PROCESSES.lock().start(id, space, thread);
    Ok(())
}

/// The entry function of a process's thread. Nothing on the stack is dropped.
fn run(id: ProcessId, root: u64, entry: u64, argument: u64) {
    // SAFETY: the table entry owns the address space, and `end` detaches the thread before that is
    // freed. The thread belongs to the process now, and leaves its stack to the program's entries
    // into the kernel.
    unsafe {
        task::attach_process(id.get(), root);
        user::enter_program(entry, STACK_TOP, argument)
    }
}

/// The process that the current thread belongs to.
pub(crate) fn current() -> ProcessId {
    let number = task::current_process().expect("only the thread of a process gets here");
    ProcessId::from_number(number)
}

/// The name of the program that the current process runs.
pub(crate) fn current_program() -> &'static str {
    PROCESSES.lock().name(current())
}

/// Lets the current process change its memory.
pub(crate) fn with_current_space<Value>(action: impl FnOnce(&mut UserSpace) -> Value) -> Value {
    let id = current();
    let mut space = PROCESSES.lock().take_space(id);
    let value = action(&mut space);
    PROCESSES.lock().return_space(id, space);
    value
}

/// Ends the current process.
pub(crate) fn end(status: ExitStatus) -> ! {
    let id = current();
    task::detach_process();
    let space = PROCESSES.lock().take_space(id);
    drop(space);
    loop {
        let ended_child = PROCESSES.lock().finish(id, status);
        match ended_child {
            Some(thread) => thread.join(),
            None => break,
        }
    }
    ENDINGS.wake_all();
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
    let status = wait_for_end(Parent::Kernel, child)?;
    release(Parent::Kernel, child).then_some(status)
}

/// Waits until a child has ended, but keeps it for [`release`]. `None` if there is no such child.
pub(crate) fn wait_for_end(parent: Parent, child: ProcessId) -> Option<ExitStatus> {
    let mut state = ChildState::Unknown;
    ENDINGS.wait_until(|| {
        state = PROCESSES.lock().child_state(parent, child);
        state != ChildState::Running
    });
    match state {
        ChildState::Ended(status) => Some(status),
        ChildState::Unknown | ChildState::Running => None,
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
pub fn count() -> usize {
    PROCESSES.lock().count()
}
