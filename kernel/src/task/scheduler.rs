//! Preemptive round robin: which thread runs next, and which threads wait for what.
//!
//! This only keeps the books. Its callers switch stacks and unmap those of finished threads, so
//! nothing here allocates, and all of it is tested on the host.

use super::table::{ThreadId, ThreadIndex, ThreadQueue, ThreadTable, UserThread, WaitChannel};
use crate::arch::user::UserContext;
use crate::time::Instant;

/// Exactly one thread runs. Every other one is ready, sleeping, in a wait queue, waiting to join a
/// thread, or it is the idle thread.
pub struct Scheduler<Stack> {
    table: ThreadTable<Stack>,
    ready: ThreadQueue,
    sleeping: ThreadQueue,
    /// `None` until [`Self::adopt_running_thread`].
    current: Option<ThreadIndex>,
    /// Runs when no other thread can, and is never in a queue.
    idle: Option<ThreadIndex>,
    /// The thread that the CPU is leaving, from [`Self::next_switch`] to [`Self::finish_switch`].
    leaving: Option<ThreadIndex>,
    is_current_finished: bool,
}

/// What the CPU must do to leave one thread for another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Switch {
    /// Where the next thread stopped.
    pub stack_pointer: u64,
    /// The programs of the two threads.
    pub from: Option<UserContext>,
    pub to: Option<UserContext>,
}

impl<Stack> Scheduler<Stack> {
    pub const EMPTY: Self = Self {
        table: ThreadTable::EMPTY,
        ready: ThreadQueue::EMPTY,
        sleeping: ThreadQueue::EMPTY,
        current: None,
        idle: None,
        leaving: None,
        is_current_finished: false,
    };

    /// Makes the code that runs now a thread. Its stack is never freed.
    pub fn adopt_running_thread(&mut self, name: &'static str) {
        assert!(self.current.is_none(), "only the first thread can be adopted");
        self.current = Some(self.table.add(name, None, 0).index);
    }

    /// Adds a thread that is ready to run.
    pub fn add(&mut self, name: &'static str, stack: Stack, stack_pointer: u64) -> ThreadId {
        let id = self.table.add(name, Some(stack), stack_pointer);
        self.ready.push(&mut self.table, id.index);
        id
    }

    pub fn add_idle(&mut self, name: &'static str, stack: Stack, stack_pointer: u64) {
        self.idle = Some(self.table.add(name, Some(stack), stack_pointer).index);
    }

    pub fn current_name(&self) -> &'static str {
        self.table[self.current()].name
    }

    /// `None` for the boot stack.
    pub fn current_stack(&self) -> Option<&Stack> {
        self.table[self.current()].stack.as_ref()
    }

    pub fn current_user(&self) -> Option<UserThread> {
        self.table[self.current()].user
    }

    pub fn set_current_user(&mut self, user: Option<UserThread>) {
        let current = self.current();
        self.table[current].user = user;
    }

    pub fn has_ready_thread(&self) -> bool {
        self.ready.first().is_some()
    }

    /// Lets every thread that is ready run before the current one goes on.
    pub fn give_way(&mut self) {
        let current = self.current();
        if self.idle != Some(current) {
            self.ready.push(&mut self.table, current);
        }
    }

    pub fn sleep_until(&mut self, wake_time: Instant) {
        self.sleep_in(None, wake_time, false);
    }

    /// Makes the current thread wait for [`Self::wake_sleeper`] on `channel`, but not past
    /// `wake_time`.
    pub fn wait_on_channel_until(&mut self, channel: WaitChannel, wake_time: Instant) {
        self.sleep_in(Some(channel), wake_time, false);
    }

    /// As [`Self::wait_on_channel_until`], but [`Self::interrupt`] wakes the thread too.
    pub fn wait_interruptibly_until(&mut self, channel: WaitChannel, wake_time: Instant) {
        self.sleep_in(Some(channel), wake_time, true);
    }

    fn sleep_in(
        &mut self,
        channel: Option<WaitChannel>,
        wake_time: Instant,
        can_be_interrupted: bool,
    ) {
        let current = self.current_that_may_block();
        self.table[current].wake_time = wake_time;
        self.table[current].channel = channel;
        self.table[current].can_be_interrupted = can_be_interrupted;
        self.sleeping.insert_by_wake_time(&mut self.table, current);
    }

    pub fn wait_in(&mut self, queue: &mut ThreadQueue) {
        let current = self.current_that_may_block();
        queue.push(&mut self.table, current);
    }

    /// Makes the current thread wait for the end of another. Returns false if that has finished.
    pub fn wait_for_end_of(&mut self, thread: ThreadId) -> bool {
        let current = self.current_that_may_block();
        let is_running = self.table.contains(thread);
        if is_running {
            assert!(thread.index != current, "a thread can't join itself");
            self.table[thread.index].joiner = Some(current);
        }
        is_running
    }

    /// The current thread never runs again.
    pub fn finish_current(&mut self) {
        self.current_that_may_block();
        self.is_current_finished = true;
    }

    /// Makes the sleepers ready whose time has come.
    pub fn wake_sleepers(&mut self, now: Instant) {
        while let Some(first) = self.sleeping.first()
            && self.table[first].wake_time <= now
        {
            self.sleeping.pop(&mut self.table);
            self.ready.push(&mut self.table, first);
        }
    }

    /// Makes the thread ready that waits on `channel` and would time out first. Returns false if
    /// there is none.
    pub fn wake_sleeper(&mut self, channel: WaitChannel) -> bool {
        let woken = self.sleeping.remove_waiter(&mut self.table, channel);
        if let Some(thread) = woken {
            self.ready.push(&mut self.table, thread);
        }
        woken.is_some()
    }

    /// Asks a thread to stop waiting, now and in the future. It wakes if it is in a wait that allows
    /// this. Does nothing if the thread has finished.
    pub fn interrupt(&mut self, thread: ThreadId) {
        if !self.table.contains(thread) {
            return;
        }
        self.table[thread.index].is_interrupted = true;
        if self.table[thread.index].can_be_interrupted
            && self.sleeping.remove(&mut self.table, thread.index)
        {
            self.ready.push(&mut self.table, thread.index);
        }
    }

    pub fn is_current_interrupted(&self) -> bool {
        self.table[self.current()].is_interrupted
    }

    /// Makes the thread ready that has waited longest. Returns false if there is none.
    pub fn wake_one(&mut self, queue: &mut ThreadQueue) -> bool {
        let woken = queue.pop(&mut self.table);
        if let Some(thread) = woken {
            self.ready.push(&mut self.table, thread);
        }
        woken.is_some()
    }

    /// Chooses the next thread and returns how to get there. `None` if the current one goes on.
    /// The current thread must have been put where it belongs, for example by
    /// [`Self::give_way`]. After the switch, [`Self::finish_switch`] must follow.
    pub fn next_switch(&mut self) -> Option<Switch> {
        let current = self.current();
        let next = self.ready.pop(&mut self.table).or(self.idle);
        let next = next.expect("the idle thread can always run");
        if next == current {
            return None;
        }
        assert!(self.leaving.is_none(), "the last switch was never finished");
        self.leaving = Some(current);
        self.current = Some(next);
        let context = |thread: ThreadIndex| self.table[thread].user.map(|user| user.context);
        Some(Switch {
            stack_pointer: self.table[next].stack_pointer,
            from: context(current),
            to: context(next),
        })
    }

    /// Records where the thread stopped that the CPU has left. If it is finished, removes it,
    /// wakes its joiner and returns its stack, which nothing uses any more.
    pub fn finish_switch(&mut self, stack_pointer: u64) -> Option<Stack> {
        let left = self.leaving.take().expect("a switch is finished once");
        if !core::mem::take(&mut self.is_current_finished) {
            self.table[left].stack_pointer = stack_pointer;
            return None;
        }
        let thread = self.table.remove(left);
        if let Some(joiner) = thread.joiner {
            self.ready.push(&mut self.table, joiner);
        }
        thread.stack
    }

    fn current(&self) -> ThreadIndex {
        self.current.expect("threads are set up")
    }

    fn current_that_may_block(&self) -> ThreadIndex {
        let current = self.current();
        assert!(self.idle != Some(current), "the idle thread can't wait or finish");
        current
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDLE_STACK: u64 = 1000;

    /// Threads named after their stacks: the main thread and `count` ready ones, whose stack
    /// pointers count from 1.
    struct Machine {
        scheduler: Box<Scheduler<u64>>,
        threads: Vec<ThreadId>,
        freed: Vec<u64>,
    }

    impl Machine {
        fn new(names: &[&'static str]) -> Self {
            let mut scheduler = Box::new(Scheduler::EMPTY);
            scheduler.adopt_running_thread("main");
            scheduler.add_idle("idle", IDLE_STACK, IDLE_STACK);
            let threads = names
                .iter()
                .zip(1..)
                .map(|(&name, stack)| scheduler.add(name, stack, stack))
                .collect();
            Self { scheduler, threads, freed: Vec::new() }
        }

        /// Runs what a thread does to give up the CPU, then switches. Returns who runs.
        fn step(&mut self, action: impl FnOnce(&mut Scheduler<u64>)) -> &'static str {
            action(&mut self.scheduler);
            if self.scheduler.next_switch().is_some() {
                self.freed.extend(self.scheduler.finish_switch(0));
            }
            self.scheduler.current_name()
        }

        fn give_way(&mut self) -> &'static str {
            self.step(Scheduler::give_way)
        }
    }

    fn at(nanoseconds: u64) -> Instant {
        Instant::from_nanoseconds(nanoseconds)
    }

    #[test]
    fn ready_threads_take_turns() {
        let mut machine = Machine::new(&["a", "b"]);
        let order: Vec<_> = (0..6).map(|_| machine.give_way()).collect();
        assert_eq!(order, ["a", "b", "main", "a", "b", "main"]);
    }

    #[test]
    fn a_thread_that_is_alone_goes_on_without_a_switch() {
        let mut machine = Machine::new(&[]);
        machine.scheduler.give_way();
        assert_eq!(machine.scheduler.next_switch(), None);
        assert_eq!(machine.scheduler.current_name(), "main");
    }

    #[test]
    fn a_thread_resumes_where_it_stopped() {
        let mut machine = Machine::new(&["a"]);
        let scheduler = &mut machine.scheduler;
        scheduler.give_way();
        let next_stack = |scheduler: &mut Scheduler<u64>| {
            scheduler.next_switch().map(|switch| switch.stack_pointer)
        };
        assert_eq!(next_stack(scheduler), Some(1));
        assert_eq!(scheduler.finish_switch(77), None);
        scheduler.give_way();
        assert_eq!(next_stack(scheduler), Some(77));
        assert_eq!(scheduler.finish_switch(88), None);
        scheduler.give_way();
        assert_eq!(next_stack(scheduler), Some(88));
    }

    #[test]
    fn a_switch_names_the_programs_of_both_threads() {
        let mut machine = Machine::new(&["a", "b"]);
        let user = |process| UserThread { process, context: UserContext::from_raw(process, 0) };
        machine.give_way();
        machine.scheduler.set_current_user(Some(user(1)));
        machine.give_way();
        machine.scheduler.set_current_user(Some(user(2)));
        let mut contexts = Vec::new();
        for _ in 0..4 {
            machine.scheduler.give_way();
            let switch = machine.scheduler.next_switch().unwrap();
            machine.scheduler.finish_switch(0);
            contexts.push((switch.from, switch.to));
        }
        let [first, second] = [user(1), user(2)].map(|user| Some(user.context));
        assert_eq!(
            contexts,
            [(second, None), (None, first), (first, second), (second, None)],
            "main has no program"
        );
        assert_eq!(machine.scheduler.current_user(), None);
    }

    #[test]
    fn sleepers_wake_at_their_time_and_not_before() {
        let mut machine = Machine::new(&["a", "b"]);
        assert_eq!(machine.step(|scheduler| scheduler.sleep_until(at(30))), "a");
        assert_eq!(machine.step(|scheduler| scheduler.sleep_until(at(10))), "b");
        assert_eq!(machine.step(|scheduler| scheduler.sleep_until(at(20))), "idle");
        machine.scheduler.wake_sleepers(at(9));
        assert!(!machine.scheduler.has_ready_thread());
        assert_eq!(machine.give_way(), "idle");
        machine.scheduler.wake_sleepers(at(10));
        assert_eq!(machine.give_way(), "a");
        machine.scheduler.wake_sleepers(at(30));
        assert_eq!(machine.give_way(), "b");
        assert_eq!(machine.give_way(), "main");
    }

    #[test]
    fn a_wait_with_a_timeout_ends_at_the_wakeup_or_at_its_time() {
        const CHANNEL: WaitChannel = WaitChannel(8);
        let mut machine = Machine::new(&["a", "b", "c"]);
        let wait = |wake_time| {
            move |scheduler: &mut Scheduler<u64>| {
                scheduler.wait_on_channel_until(CHANNEL, at(wake_time));
            }
        };
        machine.give_way();
        assert_eq!(machine.step(wait(30)), "b");
        assert_eq!(machine.step(|scheduler| scheduler.sleep_until(at(20))), "c");
        assert_eq!(machine.step(wait(10)), "main");
        assert!(!machine.scheduler.wake_sleeper(WaitChannel(16)));
        assert!(machine.scheduler.wake_sleeper(CHANNEL));
        assert_eq!(machine.give_way(), "c");
        assert_eq!(machine.give_way(), "main");
        machine.scheduler.wake_sleepers(at(30));
        assert!(!machine.scheduler.wake_sleeper(CHANNEL), "the time was up first");
        let order: Vec<_> = (0..4).map(|_| machine.give_way()).collect();
        assert_eq!(order, ["c", "b", "a", "main"], "c was ready before the time was up");
    }

    #[test]
    fn a_wait_queue_wakes_in_order_of_arrival() {
        let mut machine = Machine::new(&["a", "b", "c"]);
        let mut queue = ThreadQueue::EMPTY;
        machine.give_way();
        for next in ["b", "c", "main"] {
            assert_eq!(machine.step(|scheduler| scheduler.wait_in(&mut queue)), next);
        }
        assert_eq!(machine.give_way(), "main");
        assert!(machine.scheduler.wake_one(&mut queue));
        assert_eq!(machine.give_way(), "a");
        assert_eq!(machine.give_way(), "main");
        assert!(machine.scheduler.wake_one(&mut queue));
        assert!(machine.scheduler.wake_one(&mut queue));
        assert!(!machine.scheduler.wake_one(&mut queue));
        let order: Vec<_> = (0..4).map(|_| machine.give_way()).collect();
        assert_eq!(order, ["a", "b", "c", "main"]);
    }

    #[test]
    fn a_finished_thread_gives_back_its_stack_and_wakes_its_joiner() {
        let mut machine = Machine::new(&["a", "b"]);
        let a = machine.threads[0];
        assert_eq!(
            machine.step(|scheduler| assert!(scheduler.wait_for_end_of(a))),
            "a",
            "the joiner waits"
        );
        assert_eq!(machine.freed, []);
        assert_eq!(machine.step(Scheduler::finish_current), "b");
        assert_eq!(machine.freed, [1]);
        assert_eq!(machine.give_way(), "main");
        assert!(!machine.scheduler.wait_for_end_of(a));
    }

    #[test]
    fn a_handle_never_refers_to_the_next_thread_in_the_entry() {
        let mut machine = Machine::new(&["a"]);
        let a = machine.threads[0];
        machine.give_way();
        machine.step(Scheduler::finish_current);
        let next = machine.scheduler.add("next", 5, 5);
        assert_eq!(next.index, a.index);
        assert!(!machine.scheduler.wait_for_end_of(a));
        assert!(machine.scheduler.wait_for_end_of(next));
    }

    #[test]
    fn the_idle_thread_runs_after_the_last_thread_has_finished() {
        let mut machine = Machine::new(&[]);
        assert_eq!(machine.step(Scheduler::finish_current), "idle");
        assert_eq!(machine.freed, [], "the boot stack is never freed");
        assert_eq!(machine.give_way(), "idle");
    }

    #[test]
    #[should_panic(expected = "a thread can't join itself")]
    fn joining_oneself_panics() {
        let mut machine = Machine::new(&["a"]);
        machine.give_way();
        machine.scheduler.wait_for_end_of(machine.threads[0]);
    }

    #[test]
    #[should_panic(expected = "the idle thread can't wait or finish")]
    fn the_idle_thread_must_not_sleep() {
        let mut machine = Machine::new(&[]);
        machine.step(Scheduler::finish_current);
        machine.scheduler.sleep_until(at(1));
    }

    #[test]
    fn an_interruption_wakes_only_from_waits_that_allow_it() {
        const CHANNEL: WaitChannel = WaitChannel(1);
        let mut machine = Machine::new(&["a", "b", "c"]);
        let [first, second, third] = machine.threads[..] else { unreachable!() };
        assert_eq!(machine.give_way(), "a");
        let order = [
            machine.step(|scheduler| scheduler.wait_interruptibly_until(CHANNEL, at(9))),
            machine.step(|scheduler| scheduler.wait_on_channel_until(CHANNEL, at(9))),
            machine.step(|scheduler| scheduler.sleep_until(at(5))),
        ];
        assert_eq!(order, ["b", "c", "main"]);
        for thread in [second, first, third, first] {
            machine.scheduler.interrupt(thread);
        }
        assert_eq!(machine.give_way(), "a", "only the first one was woken");
        assert!(machine.scheduler.is_current_interrupted());
        assert_eq!(machine.give_way(), "main");
        assert!(!machine.scheduler.is_current_interrupted());
        assert!(machine.scheduler.wake_sleeper(CHANNEL));
        machine.scheduler.wake_sleepers(at(5));
        assert_eq!(machine.give_way(), "a");
        assert_eq!(machine.give_way(), "b");
        assert!(machine.scheduler.is_current_interrupted(), "it is told after the wait");
        assert_eq!(machine.step(Scheduler::finish_current), "c");
        machine.scheduler.interrupt(second);
    }
}
