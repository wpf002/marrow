//! Starting processes, ending them and waiting for them.
//!
//! The memory of a process is in its table entry. Its thread takes it out to change it, so that the
//! table isn't locked meanwhile. An address space is freed by its own thread after that has gone back
//! to the kernel's page tables.

use super::log_lines::Killed;
use super::table::{ChildState, Parent, ProcessTable};
use super::{ProcessId, ProcessName};
use crate::arch::exception::ExceptionFrame;
use crate::arch::{self, user};
use crate::fs::open_files::OpenFiles;
use crate::fs::path::Path;
use crate::memory::user_space::{OutOfMemory, UserSpace};
use crate::sync::{SpinLock, ThreadLock};
use crate::task::sleep_lock::SleepLock;
use crate::task::{self, JoinHandle, WaitQueue};
use crate::{fs, info, memory, programs};
use abi::layout::{IMAGE_END, IMAGE_START, PAGE_SIZE, STACK_TOP};
use abi::limits::IMAGE_PAGES;
use abi::{Error, ExitStatus};
use core::fmt;
#[cfg(not(feature = "guest-tests"))]
use core::time::Duration;
use elf::{ElfError, Image};
use marrowfs::NodeId;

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
}

impl fmt::Display for SpawnError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSuchProgram => write!(formatter, "there is no program with this name"),
            Self::File(error) => write!(formatter, "can't read the file: {error:?}"),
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
pub fn spawn_image(name: &str, file: &[u8], argument: u64) -> Result<ProcessId, SpawnError> {
    spawn_executable(Parent::Kernel, name, file, argument)
}

/// Starts the executable in a file of the root filesystem.
pub fn spawn_file(parent: Parent, path: Path, argument: u64) -> Result<ProcessId, SpawnError> {
    let _loading = LOADING.lock();
    let file = fs::with_root(|root| {
        root.read_program(path, LARGEST_FILE as usize, memory::allocate_for_program)
    });
    let file = file.map_err(SpawnError::File)?;
    let name = path.split_last().map_or("", |(_, name)| name.as_str());
    spawn_executable(parent, name, &file, argument)
}

pub(crate) fn spawn_child(
    parent: Parent,
    program: &str,
    argument: u64,
) -> Result<ProcessId, SpawnError> {
    let program = programs::find(program).ok_or(SpawnError::NoSuchProgram)?;
    spawn_executable(parent, program.name, program.file, argument)
}

fn spawn_executable(
    parent: Parent,
    name: &str,
    file: &[u8],
    argument: u64,
) -> Result<ProcessId, SpawnError> {
    let image = Image::parse(file, IMAGE_START..IMAGE_END).map_err(SpawnError::Executable)?;
    let page_count: u64 =
        image.segments().iter().map(|segment| segment.mapped_size() / PAGE_SIZE).sum();
    if page_count > IMAGE_PAGES {
        return Err(SpawnError::TooManyPages);
    }
    let name = ProcessName::new(name.as_bytes());
    let id = PROCESSES.lock().reserve(parent, name).ok_or(SpawnError::LimitReached)?;
    start(id, &image, argument).inspect_err(|_| PROCESSES.lock().cancel(id))?;
    Ok(id)
}

fn start(id: ProcessId, image: &Image, argument: u64) -> Result<(), SpawnError> {
    let mut space = UserSpace::new()?;
    space.load(image)?;
    let (root, entry) = (space.root(), image.entry);
    let _starting = STARTING.lock();
    let thread = task::spawn(THREAD_NAME, move || run(id, root, entry, argument))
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
pub(crate) fn current_program() -> ProcessName {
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

/// Lets the current process use its table of open files. `action` must be quick, because interrupts
/// are masked.
pub(crate) fn with_open_files<Value>(action: impl FnOnce(&mut OpenFiles) -> Value) -> Value {
    let id = current();
    action(PROCESSES.lock().open_files(id))
}

/// Whether any process has the file or directory open.
pub(crate) fn is_open(node: NodeId) -> bool {
    PROCESSES.lock().is_open(node)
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

/// Waits until a child of the kernel has ended, but not much longer than `timeout`. Returns whether
/// it has. If so, [`wait`] returns at once.
#[cfg(not(feature = "guest-tests"))]
pub fn ends_within(child: ProcessId, timeout: Duration) -> bool {
    ENDINGS.wait_until_timeout(timeout, || !is_running(child))
}

/// Whether a child of the kernel hasn't ended yet.
pub fn is_running(child: ProcessId) -> bool {
    PROCESSES.lock().child_state(Parent::Kernel, child) == ChildState::Running
}

/// Processes that run or that nobody has waited for.
pub fn count() -> usize {
    PROCESSES.lock().count()
}
