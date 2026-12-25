use super::*;
use std::collections::VecDeque;

const LIMIT: Duration = Duration::from_secs(1);
const NEVER_ASKED: usize = MOST_SLOTS;

#[derive(Default)]
struct FakeTarget {
    most_active: usize,
    started: Vec<(usize, char)>,
    events: VecDeque<Event>,
    is_dead: bool,
}

impl RequestTarget for FakeTarget {
    type Command = char;

    fn most_active(&self) -> usize {
        self.most_active
    }

    fn start(&mut self, slot: usize, command: &char) {
        self.started.push((slot, *command));
    }

    fn poll(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    fn is_alive(&self) -> bool {
        !self.is_dead
    }
}

fn table(most_active: usize) -> RequestTable<FakeTarget> {
    RequestTable::new(FakeTarget { most_active, ..FakeTarget::default() })
}

fn target(table: &mut RequestTable<FakeTarget>) -> &mut FakeTarget {
    match &mut table.phase {
        Phase::Working(target) => target,
        _ => panic!("the table has no target"),
    }
}

fn at(milliseconds: u64) -> Instant {
    Instant::from_nanoseconds(milliseconds * 1_000_000)
}

fn finished(slot: usize) -> Event {
    Event::Finished { slot, result: Ok(()) }
}

const SUCCESS: Option<Outcome> = Some(Outcome::Answered(Ok(())));

#[test]
fn queued_requests_start_in_order_and_their_time_counts_from_then() {
    let mut table = table(1);
    for (slot, command) in [(3, 'a'), (1, 'b'), (2, 'c')] {
        assert_eq!(table.submit(slot, command, LIMIT, at(0)), Submission::Accepted);
    }
    assert_eq!(target(&mut table).started, [(3, 'a')]);
    target(&mut table).events.push_back(finished(3));
    assert!(table.advance(1, at(900)));
    assert_eq!(target(&mut table).started, [(3, 'a'), (1, 'b')]);
    assert_eq!(table.take_outcome(3), SUCCESS);
    assert_eq!(table.take_outcome(3), None);
    assert!(!table.needs_recovery(at(1899)));
    assert!(table.needs_recovery(at(1900)));
}

#[test]
fn several_requests_end_in_any_order() {
    let mut table = table(2);
    for slot in 0..3 {
        table.submit(slot, 'x', LIMIT, at(0));
    }
    assert_eq!(target(&mut table).started.len(), 2);
    let refused = Event::Finished { slot: 1, result: Err(7) };
    target(&mut table).events.extend([refused, finished(0)]);
    assert!(table.advance(1, at(1)));
    assert_eq!(table.take_outcome(1), Some(Outcome::Answered(Err(BlockError::Device(7)))));
    assert_eq!(table.take_outcome(0), SUCCESS);
    assert_eq!(table.take_outcome(2), None);
    target(&mut table).events.push_back(finished(2));
    assert!(!table.advance(2, at(1)), "only the caller's own request has ended");
}

#[test]
fn ends_of_requests_that_the_device_does_not_have_are_strays() {
    let mut table = table(1);
    table.submit(0, 'a', LIMIT, at(0));
    table.submit(1, 'b', LIMIT, at(0));
    for event in [finished(1), finished(5), finished(usize::MAX), Event::Stray(77)] {
        target(&mut table).events.push_back(event);
        assert!(!table.advance(0, at(0)));
        assert!(table.take_stray().is_some());
        assert_eq!(table.take_stray(), None);
    }
    assert_eq!((table.take_outcome(0), table.take_outcome(1)), (None, None));
}

#[test]
fn endless_reports_do_not_keep_the_cpu() {
    let mut table = table(1);
    target(&mut table).events.extend([Event::Stray(1); 1000]);
    table.advance(NEVER_ASKED, at(0));
    assert_eq!(target(&mut table).events.len(), 1000 - 2 * MOST_SLOTS);
}

#[test]
fn a_silent_device_is_recovered_by_one_thread_and_only_active_requests_are_interrupted() {
    let mut table = table(1);
    table.submit(0, 'a', LIMIT, at(0));
    table.submit(1, 'b', LIMIT, at(0));
    assert!(table.begin_recovery(at(999)).is_none());
    let (target_out, fault) = table.begin_recovery(at(1000)).unwrap();
    assert_eq!(fault, Fault::Silent);
    assert!(table.begin_recovery(at(1000)).is_none());
    assert_eq!(table.submit(2, 'c', LIMIT, at(1000)), Submission::NotNow);
    assert!(!table.advance(0, at(1000)));
    assert_eq!(table.take_outcome(0), None, "the device could still use the slot");
    table.end_recovery(Some((target_out, Recovery::Reset)), at(5000));
    let own_failure = Outcome::Interrupted(Some(BlockError::TimedOut));
    assert_eq!(table.take_outcome(0), Some(own_failure));
    assert_eq!(target(&mut table).started, [(0, 'a'), (1, 'b')]);
    assert!(!table.needs_recovery(at(5999)));
}

#[test]
fn a_failed_command_is_answered_after_the_recovery() {
    let mut table = table(1);
    table.submit(0, 'a', LIMIT, at(0));
    table.submit(1, 'b', LIMIT, at(0));
    target(&mut table).events.push_back(Event::Stopped { slot: 0, status: 0x40 });
    table.advance(0, at(1));
    assert_eq!(table.take_outcome(0), None);
    assert_eq!(target(&mut table).started.len(), 1, "a stopped device gets no commands");
    let (target_out, fault) = table.begin_recovery(at(1)).unwrap();
    assert_eq!(fault, Fault::Command { slot: 0, status: 0x40 });
    table.end_recovery(Some((target_out, Recovery::Reset)), at(2));
    assert_eq!(table.take_outcome(0), Some(Outcome::Answered(Err(BlockError::Device(0x40)))));
    assert!(!table.is_hopeless());
}

#[test]
fn a_request_does_not_answer_for_the_silence_about_others() {
    let mut table = table(2);
    table.submit(0, 'a', LIMIT, at(0));
    table.submit(1, 'b', LIMIT, at(500));
    let (target, _) = table.begin_recovery(at(1000)).unwrap();
    // The other time limit passes during the recovery.
    table.end_recovery(Some((target, Recovery::Reset)), at(9000));
    let own_failure = Outcome::Interrupted(Some(BlockError::TimedOut));
    assert_eq!(table.take_outcome(0), Some(own_failure));
    assert_eq!(table.take_outcome(1), Some(Outcome::Interrupted(None)));
}

#[test]
fn a_disturbed_command_can_be_repeated() {
    let mut table = table(1);
    table.submit(0, 'a', LIMIT, at(0));
    target(&mut table).events.push_back(Event::Disturbed { slot: 0, status: 0x80 });
    table.advance(0, at(1));
    let (target, fault) = table.begin_recovery(at(1)).unwrap();
    assert_eq!(fault, Fault::Disturbed { slot: 0, status: 0x80 });
    table.end_recovery(Some((target, Recovery::Resumed)), at(2));
    let own_failure = Outcome::Interrupted(Some(BlockError::Device(0x80)));
    assert_eq!(table.take_outcome(0), Some(own_failure));
    assert_eq!(table.resets(), 0);
}

#[test]
fn a_reset_counts_whatever_the_reason_for_the_recovery_was() {
    let events = [
        Event::Reconnected,
        Event::Disturbed { slot: 0, status: 0x80 },
        Event::Stopped { slot: 0, status: 0x40 },
    ];
    for event in events {
        let mut table = table(1);
        table.submit(0, 'a', LIMIT, at(0));
        target(&mut table).events.push_back(event);
        table.advance(0, at(1));
        let (target, _) = table.begin_recovery(at(1)).unwrap();
        table.end_recovery(Some((target, Recovery::Reset)), at(2));
        assert_eq!(table.resets(), 1, "{event:?}");
    }
}

#[test]
fn a_device_that_stays_silent_is_hopeless_unless_it_answers_in_between() {
    let mut table = table(1);
    let mut time = 0;
    let mut be_silent = |table: &mut RequestTable<FakeTarget>| {
        table.submit(0, 'a', LIMIT, at(time));
        time += 1000;
        let (target, _) = table.begin_recovery(at(time)).unwrap();
        let is_hopeless = table.is_hopeless();
        table.end_recovery(Some((target, Recovery::Reset)), at(time));
        table.take_outcome(0);
        is_hopeless
    };
    assert_eq!([(); 3].map(|()| be_silent(&mut table)), [false; 3]);
    table.submit(1, 'b', LIMIT, at(0));
    target(&mut table).events.push_back(finished(1));
    table.advance(1, at(0));
    assert_eq!([(); 4].map(|()| be_silent(&mut table)), [false, false, false, true]);
}

#[test]
fn a_dead_device_that_cannot_be_recovered_fails_everything() {
    let mut table = table(1);
    table.submit(0, 'a', LIMIT, at(0));
    table.submit(1, 'b', LIMIT, at(0));
    table.check_device();
    assert!(!table.needs_recovery(at(0)));
    target(&mut table).is_dead = true;
    table.check_device();
    assert_eq!(table.begin_recovery(at(0)).map(|(_, fault)| fault), Some(Fault::Dead));
    table.end_recovery(None, at(0));
    let unavailable = Some(Outcome::Answered(Err(BlockError::Unavailable)));
    assert_eq!((table.take_outcome(0), table.take_outcome(1)), (unavailable, unavailable));
    assert!(table.has_failed());
    assert_eq!(table.submit(0, 'c', LIMIT, at(0)), Submission::Refused);
}
