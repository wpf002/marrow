//! Starting, stopping and switching threads.
//!
//! A switch happens with interrupts masked and no lock held. The thread that the CPU comes to
//! finishes it before it does anything else: it records where the other one stopped, and if that
//! one has finished, unmaps its stack. This may happen on the way out of an interrupt. It is safe
//! to take memory locks there, because a thread that holds one can't be interrupted or preempted.
//!
//! A thread belongs to a process from [`attach_process`] to [`detach_process`]. Each switch from or
//! to such a thread also changes the page tables, the FPU state and the entry stack.
//!
//! A fatal error report needs nothing from here, and it masks interrupts first, so no other thread
//! runs again.

use super::scheduler::{Scheduler, Switch};
use super::table::{ThreadId, UserThread};
use crate::arch::user::{self, UserContext};
use crate::arch::{self, context};
use crate::memory::stack::KernelStack;
use crate::memory::{self, MemoryError};
use crate::sync::{SpinLock, cpu};
use crate::time;
use core::fmt;
use core::time::Duration;

const STACK_PAGES: u64 = 8;
/// Leaves most of the stack to the code of the thread.
const MAX_ENTRY_SIZE: usize = 1024;

pub(super) static SCHEDULER: SpinLock<Scheduler<KernelStack>> = SpinLock::new(Scheduler::EMPTY);

/// There was no stack for a new thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpawnError(MemoryError);

impl fmt::Display for SpawnError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "no stack for a new thread: {}", self.0)
    }
}

/// Turns the running code into the thread "main", starts the idle thread and enables interrupts.
/// Must be called once, after memory and the clock are set up.
pub fn init() -> Result<(), SpawnError> {
    let (stack, stack_pointer) = new_stack(idle)?;
    {
        let mut scheduler = SCHEDULER.lock();
        scheduler.adopt_running_thread("main");
        scheduler.add_idle("idle", stack, stack_pointer);
    }
    arch::enable_interrupts();
    Ok(())
}

/// Starts a thread that runs `entry`, which can take up to a kilobyte. The thread runs on if the
/// handle is dropped.
pub fn spawn<Entry>(name: &'static str, entry: Entry) -> Result<JoinHandle, SpawnError>
where
    Entry: FnOnce() + Send + 'static,
{
    let (stack, stack_pointer) = new_stack(entry)?;
    Ok(JoinHandle(SCHEDULER.lock().add(name, stack, stack_pointer)))
}

pub struct JoinHandle(ThreadId);

impl JoinHandle {
    /// Waits until the thread has finished and its stack is freed.
    pub fn join(self) {
        assert_may_block();
        arch::disable_interrupts();
        let must_wait = SCHEDULER.lock().wait_for_end_of(self.0);
        if must_wait {
            switch();
        }
        arch::enable_interrupts();
    }

    /// Ends the thread's wait if that is an interruptible one, and every later one at once.
    pub fn interrupt(&self) {
        SCHEDULER.lock().interrupt(self.0);
    }
}

/// Whether somebody has asked the current thread to stop waiting.
pub fn is_interrupted() -> bool {
    SCHEDULER.lock().is_current_interrupted()
}

/// Ends the current thread, as returning from its entry function does. Values on its stack are not
/// dropped, so memory that they own is lost.
pub fn exit() -> ! {
    assert_may_block();
    arch::disable_interrupts();
    SCHEDULER.lock().finish_current();
    switch();
    unreachable!("a finished thread ran again");
}

/// Lets every other thread that is ready run first.
pub fn yield_now() {
    assert_may_block();
    arch::disable_interrupts();
    SCHEDULER.lock().give_way();
    switch();
    arch::enable_interrupts();
}

/// Waits for at least `duration`. The wait ends at a timer tick, so it takes up to one tick longer,
/// and more if other threads are ready.
pub fn sleep(duration: Duration) {
    let wake_time = time::now() + duration;
    if duration.is_zero() {
        return yield_now();
    }
    assert_may_block();
    arch::disable_interrupts();
    SCHEDULER.lock().sleep_until(wake_time);
    switch();
    arch::enable_interrupts();
}

pub fn current_name() -> &'static str {
    SCHEDULER.lock().current_name()
}

/// The process that the current thread belongs to.
pub fn current_process() -> Option<u64> {
    SCHEDULER.lock().current_user().map(|user| user.process)
}

/// Makes the current thread, which mustn't be "main", one of the process with that id. From here on
/// it runs on the page tables at `root` with a new program's FPU state.
///
/// # Safety
/// `root` must be the root of page tables that have the kernel's upper half and that stay valid
/// until [`detach_process`].
pub unsafe fn attach_process(process: u64, root: u64) {
    let mut scheduler = SCHEDULER.lock();
    assert!(scheduler.current_user().is_none(), "the thread already belongs to a process");
    let stack = scheduler.current_stack().expect("the boot stack has no room for a program");
    // SAFETY: `new_stack` left this part of the stack free, and the thread keeps its stack to the
    // end. The caller vouches for the root.
    let context = unsafe { UserContext::new(root, stack.top()) };
    scheduler.set_current_user(Some(UserThread { process, context }));
    // SAFETY: the lock masks interrupts, and the context is new.
    unsafe { user::switch_program(None, Some(context), memory::kernel_root()) };
}

/// Puts the current thread back on the kernel's page tables. Its program can't go on afterwards.
pub fn detach_process() {
    let mut scheduler = SCHEDULER.lock();
    scheduler.set_current_user(None);
    // SAFETY: the lock masks interrupts. The program's state is dropped on purpose.
    unsafe { user::switch_program(None, None, memory::kernel_root()) };
}

/// Called by the timer interrupt after its end-of-interrupt, with interrupts disabled.
pub fn on_timer_tick() {
    SCHEDULER.lock().wake_sleepers(time::now());
    on_reschedule();
}

/// Called by the software interrupt that a thread raises to give up the CPU, with interrupts
/// disabled.
pub fn on_reschedule() {
    if cpu::defer_switch() {
        return;
    }
    SCHEDULER.lock().give_way();
    switch();
}

/// Also fails in an interrupt handler, which would block the thread that it interrupted.
pub(super) fn assert_may_block() {
    cpu::assert_no_lock_held();
    assert!(arch::are_interrupts_enabled(), "a thread gave up the CPU with interrupts masked");
}

/// Runs the next thread. Interrupts must be masked, and the scheduler must know what the current
/// thread waits for. Returns, with interrupts still masked, when this thread runs again.
pub(super) fn switch() {
    cpu::assert_no_lock_held();
    let next = SCHEDULER.lock().next_switch();
    if let Some(Switch { stack_pointer, from, to }) = next {
        if from.is_some() || to.is_some() {
            // SAFETY: interrupts are masked. The CPU has been set up for the current thread since it
            // was switched to or attached. Contexts are valid as long as a thread has them.
            unsafe { user::switch_program(from, to, memory::kernel_root()) };
        }
        // SAFETY: interrupts are masked. The scheduler got the stack pointer from `new_stack` or
        // from the switch that left the thread, and the thread hasn't run since. A stack is freed
        // only after its thread has finished.
        finish_switch(unsafe { context::switch(stack_pointer) });
    }
}

/// Must be the first thing that a thread does when it gets the CPU.
fn finish_switch(left_stack_pointer: u64) {
    let finished_stack = SCHEDULER.lock().finish_switch(left_stack_pointer);
    // Takes the address space's lock, so the scheduler's must have been released.
    drop(finished_stack);
}

/// Allocates a stack that is ready to run `entry`.
fn new_stack<Entry>(entry: Entry) -> Result<(KernelStack, u64), SpawnError>
where
    Entry: FnOnce() + Send + 'static,
{
    const { assert!(size_of::<Entry>() <= MAX_ENTRY_SIZE, "the entry captures too much") };
    const { assert!(align_of::<Entry>() <= MAX_ENTRY_SIZE, "the entry is aligned too strictly") };
    let stack = KernelStack::allocate(STACK_PAGES).map_err(SpawnError)?;
    let top = stack.top() - user::CONTEXT_SIZE;
    // SAFETY: the stack is new, and far bigger than an entry of the size checked above. `run`
    // reads the entry.
    let stack_pointer = unsafe { context::prepare_stack(top, entry, run::<Entry>) };
    Ok((stack, stack_pointer))
}

/// The bottom function of every thread but the main one.
extern "sysv64" fn run<Entry>(entry: *mut Entry, left_stack_pointer: u64) -> !
where
    Entry: FnOnce() + Send + 'static,
{
    finish_switch(left_stack_pointer);
    arch::enable_interrupts();
    // SAFETY: `prepare_stack` wrote the entry there for this call alone.
    let entry = unsafe { entry.read() };
    entry();
    exit()
}

/// Halts the CPU while no thread is ready. A thread that an interrupt makes ready after the check
/// isn't missed, because interrupts stay masked until the CPU halts.
fn idle() {
    loop {
        arch::disable_interrupts();
        if SCHEDULER.lock().has_ready_thread() {
            on_reschedule();
            arch::enable_interrupts();
        } else {
            arch::wait_for_interrupt();
        }
    }
}
