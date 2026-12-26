//! Every thread's entry, and queues that link entries, so that moving a thread between queues
//! never allocates.

use crate::arch::user::UserContext;
use crate::time::Instant;
use core::ops::{Index, IndexMut};

/// Every thread needs a stack slot, so threads run out of those first.
pub const CAPACITY: usize = crate::memory::stack_slots::SLOT_COUNT;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadIndex(u16);

const _: () = assert!(CAPACITY <= u16::MAX as usize);

/// Names one thread for good, also after its entry has gone to another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadId {
    pub index: ThreadIndex,
    serial: u64,
}

/// Tells wait queues apart. Two that exist at the same time have different ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WaitChannel(pub usize);

/// What a thread has while it belongs to a process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserThread {
    /// The process id.
    pub process: u64,
    pub context: UserContext,
}

pub struct Thread<Stack> {
    pub name: &'static str,
    /// `None` for the boot stack, which is never freed.
    pub stack: Option<Stack>,
    /// Valid only while the thread isn't running.
    pub stack_pointer: u64,
    /// Valid only while the thread sleeps.
    pub wake_time: Instant,
    /// What can wake the thread before that time.
    pub channel: Option<WaitChannel>,
    /// Whether an interruption ends this sleep. Valid only while the thread sleeps.
    pub can_be_interrupted: bool,
    /// Set for good once somebody has asked the thread to stop waiting.
    pub is_interrupted: bool,
    /// The thread that waits for this one to finish.
    pub joiner: Option<ThreadIndex>,
    pub user: Option<UserThread>,
    serial: u64,
    /// The next thread in the one queue that this thread can be in.
    next: Option<ThreadIndex>,
}

pub struct ThreadTable<Stack> {
    entries: [Option<Thread<Stack>>; CAPACITY],
    next_serial: u64,
}

impl<Stack> ThreadTable<Stack> {
    pub const EMPTY: Self = Self { entries: [const { None }; CAPACITY], next_serial: 0 };

    /// Panics if the table is full.
    pub fn add(
        &mut self,
        name: &'static str,
        stack: Option<Stack>,
        stack_pointer: u64,
    ) -> ThreadId {
        let free = self.entries.iter().position(Option::is_none);
        let position = free.expect("there is an entry for every stack");
        let serial = self.next_serial;
        self.next_serial += 1;
        self.entries[position] = Some(Thread {
            name,
            stack,
            stack_pointer,
            wake_time: Instant::from_nanoseconds(0),
            channel: None,
            can_be_interrupted: false,
            is_interrupted: false,
            joiner: None,
            user: None,
            serial,
            next: None,
        });
        ThreadId { index: ThreadIndex(position as u16), serial }
    }

    pub fn remove(&mut self, index: ThreadIndex) -> Thread<Stack> {
        self.entries[usize::from(index.0)].take().expect("a thread is removed once")
    }

    /// False once the thread has been removed.
    pub fn contains(&self, id: ThreadId) -> bool {
        self.entries[usize::from(id.index.0)]
            .as_ref()
            .is_some_and(|thread| thread.serial == id.serial)
    }
}

impl<Stack> Index<ThreadIndex> for ThreadTable<Stack> {
    type Output = Thread<Stack>;

    fn index(&self, index: ThreadIndex) -> &Thread<Stack> {
        self.entries[usize::from(index.0)].as_ref().expect("a queued thread has an entry")
    }
}

impl<Stack> IndexMut<ThreadIndex> for ThreadTable<Stack> {
    fn index_mut(&mut self, index: ThreadIndex) -> &mut Thread<Stack> {
        self.entries[usize::from(index.0)].as_mut().expect("a queued thread has an entry")
    }
}

/// First in, first out. A thread can be in one queue at a time.
pub struct ThreadQueue {
    first: Option<ThreadIndex>,
    last: Option<ThreadIndex>,
}

impl ThreadQueue {
    pub const EMPTY: Self = Self { first: None, last: None };

    pub fn first(&self) -> Option<ThreadIndex> {
        self.first
    }

    pub fn push<Stack>(&mut self, table: &mut ThreadTable<Stack>, thread: ThreadIndex) {
        self.insert_after(table, self.last, thread);
    }

    pub fn pop<Stack>(&mut self, table: &mut ThreadTable<Stack>) -> Option<ThreadIndex> {
        let thread = self.first?;
        self.first = table[thread].next.take();
        if self.first.is_none() {
            self.last = None;
        }
        Some(thread)
    }

    /// Takes out the first thread that waits for `channel`.
    pub fn remove_waiter<Stack>(
        &mut self,
        table: &mut ThreadTable<Stack>,
        channel: WaitChannel,
    ) -> Option<ThreadIndex> {
        self.remove_first(table, |_, thread| thread.channel == Some(channel))
    }

    /// Takes out `thread`. Returns false if it isn't in this queue.
    pub fn remove<Stack>(&mut self, table: &mut ThreadTable<Stack>, thread: ThreadIndex) -> bool {
        self.remove_first(table, |index, _| index == thread).is_some()
    }

    fn remove_first<Stack>(
        &mut self,
        table: &mut ThreadTable<Stack>,
        matches: impl Fn(ThreadIndex, &Thread<Stack>) -> bool,
    ) -> Option<ThreadIndex> {
        let mut previous = None;
        let mut candidate = self.first?;
        while !matches(candidate, &table[candidate]) {
            previous = Some(candidate);
            candidate = table[candidate].next?;
        }
        let next = table[candidate].next.take();
        match previous {
            Some(previous) => table[previous].next = next,
            None => self.first = next,
        }
        if next.is_none() {
            self.last = previous;
        }
        Some(candidate)
    }

    /// Keeps the queue sorted by wake time. Threads with the same one stay in the order in which
    /// they came.
    pub fn insert_by_wake_time<Stack>(
        &mut self,
        table: &mut ThreadTable<Stack>,
        thread: ThreadIndex,
    ) {
        let wake_time = table[thread].wake_time;
        let mut previous = None;
        let mut next = self.first;
        while let Some(queued) = next.filter(|&queued| table[queued].wake_time <= wake_time) {
            previous = Some(queued);
            next = table[queued].next;
        }
        self.insert_after(table, previous, thread);
    }

    /// Puts `thread` first if `previous` is `None`.
    fn insert_after<Stack>(
        &mut self,
        table: &mut ThreadTable<Stack>,
        previous: Option<ThreadIndex>,
        thread: ThreadIndex,
    ) {
        let next = match previous {
            Some(previous) => table[previous].next.replace(thread),
            None => self.first.replace(thread),
        };
        table[thread].next = next;
        if next.is_none() {
            self.last = Some(thread);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table_with(count: usize) -> (ThreadTable<()>, Vec<ThreadIndex>) {
        let mut table = ThreadTable::EMPTY;
        let threads = (0..count).map(|_| table.add("test", None, 0).index).collect();
        (table, threads)
    }

    fn drain(queue: &mut ThreadQueue, table: &mut ThreadTable<()>) -> Vec<ThreadIndex> {
        std::iter::from_fn(|| queue.pop(table)).collect()
    }

    #[test]
    fn a_queue_is_first_in_first_out_and_can_be_refilled() {
        let (mut table, threads) = table_with(3);
        let mut queue = ThreadQueue::EMPTY;
        for _ in 0..2 {
            threads.iter().for_each(|&thread| queue.push(&mut table, thread));
            assert_eq!(queue.first(), Some(threads[0]));
            assert_eq!(drain(&mut queue, &mut table), threads);
            assert_eq!(queue.first(), None);
        }
    }

    #[test]
    fn a_popped_thread_can_go_to_the_back() {
        let (mut table, threads) = table_with(3);
        let mut queue = ThreadQueue::EMPTY;
        threads.iter().for_each(|&thread| queue.push(&mut table, thread));
        let first = queue.pop(&mut table).unwrap();
        queue.push(&mut table, first);
        assert_eq!(drain(&mut queue, &mut table), [threads[1], threads[2], threads[0]]);
    }

    #[test]
    fn a_waiter_can_leave_from_anywhere_in_the_queue() {
        const CHANNEL: WaitChannel = WaitChannel(1);
        for leaving in 0..3 {
            let (mut table, threads) = table_with(4);
            let mut queue = ThreadQueue::EMPTY;
            assert_eq!(queue.remove_waiter(&mut table, CHANNEL), None);
            threads[..3].iter().for_each(|&thread| queue.push(&mut table, thread));
            table[threads[leaving]].channel = Some(CHANNEL);
            assert_eq!(queue.remove_waiter(&mut table, WaitChannel(2)), None);
            assert_eq!(queue.remove_waiter(&mut table, CHANNEL), Some(threads[leaving]));
            queue.push(&mut table, threads[3]);
            let mut expected = threads.clone();
            expected.remove(leaving);
            assert_eq!(drain(&mut queue, &mut table), expected);
        }
    }

    #[test]
    fn sleepers_are_sorted_and_equal_wake_times_keep_their_order() {
        let (mut table, threads) = table_with(5);
        let mut queue = ThreadQueue::EMPTY;
        for (&thread, wake_time) in threads.iter().zip([30, 10, 30, 20, 10]) {
            table[thread].wake_time = Instant::from_nanoseconds(wake_time);
            queue.insert_by_wake_time(&mut table, thread);
        }
        let expected = [1, 4, 3, 0, 2].map(|position| threads[position]);
        assert_eq!(drain(&mut queue, &mut table), expected);
        // The last thread must be known after insertions in the middle.
        queue.push(&mut table, threads[0]);
        queue.push(&mut table, threads[1]);
        assert_eq!(drain(&mut queue, &mut table), threads[..2]);
    }

    #[test]
    fn a_reused_entry_belongs_to_a_new_thread() {
        let mut table = ThreadTable::EMPTY;
        let old = table.add("old", Some(1), 0);
        assert!(table.contains(old));
        assert_eq!(table.remove(old.index).stack, Some(1));
        assert!(!table.contains(old));
        let new = table.add("new", Some(2), 0);
        assert_eq!(new.index, old.index);
        assert!(table.contains(new) && !table.contains(old));
    }

    #[test]
    #[should_panic(expected = "there is an entry for every stack")]
    fn a_full_table_refuses_another_thread() {
        let (mut table, _) = table_with(CAPACITY);
        table.add("one too many", None, 0);
    }
}
