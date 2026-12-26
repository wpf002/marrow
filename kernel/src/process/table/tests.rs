//! Tests of the process table.

use super::*;
use std::cell::RefCell;

const DONE: ExitStatus = ExitStatus::Exited(7);

/// Threads are named by the number of their process.
type Table = ProcessTable<(), u64>;

fn run(table: &mut Table, id: ProcessId) -> bool {
    let descriptors = Descriptors::EMPTY;
    table.start(id, Resources { space: (), pages: 5, thread: id.get(), descriptors }).is_some()
}

fn start_as(table: &mut Table, relations: Relations) -> ProcessId {
    let id = table.reserve(relations, "p").unwrap();
    assert!(!run(table, id));
    id
}

fn start(table: &mut Table, parent: Parent) -> ProcessId {
    start_as(table, Relations::child_of(parent))
}

const MACHINE: TerminalId = TerminalId::MACHINE;
const USER: u32 = 1000;

/// A child that is the first of its group.
fn leader_of(parent: ProcessId, takes_foreground: bool) -> Relations {
    Relations {
        group: Group::New,
        takes_foreground,
        ..Relations::child_of(Parent::Process(parent))
    }
}

/// A table with `init` and a shell that has the foreground.
fn with_shell() -> (Table, ProcessId, ProcessId) {
    let mut table = Table::EMPTY;
    let as_init =
        Relations { is_init: true, takes_foreground: true, ..Relations::child_of(Parent::Kernel) };
    let init = start_as(&mut table, as_init);
    let shell = start_as(&mut table, leader_of(init, true));
    (table, init, shell)
}

/// Which threads `action` interrupts.
fn interrupted(action: impl FnOnce(&dyn Fn(&u64)) -> bool) -> Vec<u64> {
    let threads = RefCell::new(Vec::new());
    let has_any = action(&|thread| threads.borrow_mut().push(*thread));
    assert_eq!(has_any, !threads.borrow().is_empty());
    threads.into_inner()
}

#[test]
fn a_child_can_be_waited_for_once_and_only_by_its_parent() {
    let mut table = Table::EMPTY;
    let parent = start(&mut table, Parent::Kernel);
    let as_parent = Parent::Process(parent);
    assert_eq!(table.children_state(as_parent), Children::None);
    let child = start(&mut table, as_parent);
    assert_eq!(table.child_state(as_parent, child), ChildState::Running);
    assert_eq!(table.children_state(as_parent), Children::AllRunning);
    assert_eq!(table.release(as_parent, child), None, "it still runs");
    assert_eq!(table.finish(child, DONE), None);
    assert_eq!(table.child_state(as_parent, child), ChildState::Ended(DONE));
    assert_eq!(table.children_state(as_parent), Children::Ended(child, DONE));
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
    let mut table = Table::EMPTY;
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
fn init_adopts_orphans_beyond_its_limit() {
    let (mut table, init, shell) = with_shell();
    let as_init = Parent::Process(init);
    let middle = start(&mut table, Parent::Process(shell));
    let orphans = [(); CHILDREN].map(|()| start(&mut table, Parent::Process(middle)));
    table.finish(middle, DONE);
    assert_eq!(table.child_state(as_init, middle), ChildState::Unknown);
    assert_eq!(table.child_state(as_init, orphans[0]), ChildState::Running);
    for _ in 1..CHILDREN {
        start(&mut table, as_init);
    }
    let one_more = Relations::child_of(as_init);
    assert_eq!(table.reserve(one_more, "p"), Err(Refusal::LimitReached));
    assert_eq!(table.may_end(shell, orphans[0]), Some(true), "it stays in its session");
    table.finish(orphans[0], DONE);
    assert_eq!(table.children_state(as_init), Children::Ended(orphans[0], DONE));
    assert_eq!(table.finish(init, DONE), Some(orphans[0].get()));
    assert_eq!(table.finish(init, DONE), None);
    assert_eq!(table.child_state(as_init, orphans[1]), ChildState::Unknown);
}

#[test]
fn a_process_has_a_limit_of_children() {
    let mut table = Table::EMPTY;
    let parent = start(&mut table, Parent::Kernel);
    let as_parent = Parent::Process(parent);
    let relations = Relations::child_of(as_parent);
    let children: Vec<_> = (0..CHILDREN).map(|_| start(&mut table, as_parent)).collect();
    assert_eq!(table.reserve(relations, "p"), Err(Refusal::LimitReached));
    table.finish(children[0], DONE);
    assert_eq!(table.reserve(relations, "p"), Err(Refusal::LimitReached), "nobody waited");
    table.release(as_parent, children[0]);
    let next = table.reserve(relations, "p").unwrap();
    table.cancel(next);
    while table.count() < PROCESSES {
        start(&mut table, Parent::Kernel);
    }
    for parent in [as_parent, Parent::Kernel] {
        assert_eq!(table.reserve(Relations::child_of(parent), "p"), Err(Refusal::LimitReached));
    }
}

#[test]
fn the_last_entries_are_for_init_and_the_shells() {
    let (mut table, init, shell) = with_shell();
    let mut parent = start(&mut table, Parent::Process(shell));
    while table.count() < PROCESSES - RESERVED {
        parent = start(&mut table, Parent::Process(parent));
    }
    let refused = Relations::child_of(Parent::Process(parent));
    assert_eq!(table.reserve(refused, "p"), Err(Refusal::LimitReached));
    for turn in 0..RESERVED {
        assert_eq!(table.reserve(refused, "p"), Err(Refusal::LimitReached));
        start(&mut table, Parent::Process(if turn % 2 == 0 { init } else { shell }));
    }
    let shell = Relations::child_of(Parent::Process(shell));
    assert_eq!(table.reserve(shell, "p"), Err(Refusal::LimitReached));
}

#[test]
fn ids_start_at_one_and_are_never_used_again() {
    let mut table = Table::EMPTY;
    for expected in 1..200 {
        let id = table.reserve(Relations::child_of(Parent::Kernel), "p").unwrap();
        assert_eq!(id.get(), expected);
        table.cancel(id);
    }
    assert_eq!(table.count(), 0);
}

#[test]
fn groups_come_from_the_parent_or_its_children() {
    let (mut table, _, shell) = with_shell();
    let as_shell = Parent::Process(shell);
    let first = start_as(&mut table, leader_of(shell, false));
    let join = Relations { group: Group::OfChild(first), ..Relations::child_of(as_shell) };
    let second = start_as(&mut table, join);
    let inner = start(&mut table, Parent::Process(second));
    let same = start(&mut table, as_shell);
    let groups = [first, second, inner, same].map(|id| table.group(id));
    assert_eq!(groups, [first, first, first, shell]);
    let by_child = Relations { group: join.group, ..Relations::child_of(Parent::Process(same)) };
    assert_eq!(table.reserve(by_child, "p"), Err(Refusal::NotPermitted));
    for id in [first, second] {
        table.finish(id, DONE);
        assert!(table.reserve(join, "p").is_ok(), "nobody has waited for {id}");
    }
}

#[test]
fn the_system_can_end_everything_except_init() {
    let (mut table, init, shell) = with_shell();
    let other_shell = start_as(&mut table, leader_of(init, false));
    let foreign = start(&mut table, Parent::Process(other_shell));
    let [first, second] = [(); 2].map(|()| start_as(&mut table, leader_of(shell, false)));
    for allowed in [(shell, shell), (first, shell), (first, second), (shell, foreign)] {
        assert_eq!(table.may_end(allowed.0, allowed.1), Some(true), "{allowed:?}");
    }
    for refused in [(first, init), (init, init)] {
        assert_eq!(table.may_end(refused.0, refused.1), Some(false), "{refused:?}");
    }
    for target in [shell, other_shell, foreign, first] {
        assert_eq!(table.may_end(init, target), Some(true));
    }
    table.finish(second, DONE);
    assert_eq!(table.may_end(init, second), None, "it has ended");
    assert_eq!(table.may_end(init, ProcessId::from_number(0)), None);
}

#[test]
fn the_first_order_to_end_counts() {
    let (mut table, _, shell) = with_shell();
    let child = start(&mut table, Parent::Process(shell));
    let order = |table: &mut Table, status| {
        interrupted(|interrupt| table.order_end(child, status, interrupt))
    };
    assert_eq!(table.ordered_end(child), None);
    assert_eq!(order(&mut table, ExitStatus::Terminated), [child.get()]);
    assert_eq!(order(&mut table, ExitStatus::Interrupted), [child.get()]);
    assert_eq!(table.ordered_end(child), Some(ExitStatus::Terminated));
    let relations = Relations::child_of(Parent::Process(child));
    assert_eq!(table.reserve(relations, "p"), Err(Refusal::ParentEnds));
    table.finish(child, DONE);
    assert_eq!(order(&mut table, ExitStatus::Terminated), []);
}

#[test]
fn a_process_can_be_told_to_end_before_it_has_a_thread() {
    let (mut table, _, shell) = with_shell();
    let relations = Relations::child_of(Parent::Process(shell));
    let child = table.reserve(relations, "p").unwrap();
    let is_running = table.order_end(child, ExitStatus::Terminated, |_| panic!("no thread"));
    assert!(is_running);
    assert!(run(&mut table, child), "the caller must interrupt the thread");
}

#[test]
fn ctrl_c_ends_the_group_in_front_but_never_a_shell() {
    let (mut table, _, shell) = with_shell();
    let ctrl_c =
        |table: &mut Table| interrupted(|interrupt| table.interrupt_group(MACHINE, interrupt));
    let in_background = start_as(&mut table, leader_of(shell, false));
    start(&mut table, Parent::Process(shell));
    assert_eq!(ctrl_c(&mut table), [], "the shell is in front");
    let leader = start_as(&mut table, leader_of(shell, true));
    let member = start(&mut table, Parent::Process(leader));
    assert_eq!(ctrl_c(&mut table), [leader.get(), member.get()]);
    assert_eq!(table.ordered_end(member), Some(ExitStatus::Interrupted));
    let join =
        Relations { group: Group::OfChild(leader), ..Relations::child_of(Parent::Process(shell)) };
    assert_eq!(table.reserve(join, "p"), Err(Refusal::GroupInterrupted));
    table.finish(leader, ExitStatus::Interrupted);
    assert_eq!(table.reserve(join, "p"), Err(Refusal::GroupInterrupted), "nobody has waited");
    assert!(table.is_in_foreground(MACHINE, shell));
    assert_eq!(table.ordered_end(in_background), None);
}

#[test]
fn a_group_gives_the_foreground_back_when_its_starter_has_nobody_left_to_wait_for() {
    let (mut table, _, shell) = with_shell();
    let first = start_as(&mut table, leader_of(shell, true));
    let join =
        Relations { group: Group::OfChild(first), ..Relations::child_of(Parent::Process(shell)) };
    let second = start_as(&mut table, join);
    let left = start(&mut table, Parent::Process(second));
    start(&mut table, Parent::Process(left));
    table.finish(first, DONE);
    assert!(table.is_in_foreground(MACHINE, first), "the shell waits for the second one");
    table.finish(second, DONE);
    assert!(
        table.is_in_foreground(MACHINE, shell),
        "what is left has nobody who waits, nor its child"
    );
}

/// The program that is left behind waits for a child to which it has given the terminal.
#[test]
fn a_program_that_is_left_behind_cannot_keep_the_foreground_with_a_child() {
    let (mut table, _, shell) = with_shell();
    let script = start_as(&mut table, leader_of(shell, true));
    let left = start(&mut table, Parent::Process(script));
    let front = start_as(&mut table, leader_of(left, true));
    assert!(table.is_in_foreground(MACHINE, front));
    table.finish(script, DONE);
    assert!(table.is_in_foreground(MACHINE, shell));
    assert_eq!(table.reserve(leader_of(left, true), "p"), Err(Refusal::NotPermitted));
}

#[test]
fn a_session_ends_with_its_first_process() {
    let (mut table, init, shell) = with_shell();
    let other_shell = start_as(&mut table, leader_of(init, false));
    let foreign = start(&mut table, Parent::Process(other_shell));
    let child = start_as(&mut table, leader_of(shell, false));
    let orphan = start(&mut table, Parent::Process(child));
    let ended_by = |table: &mut Table, id| {
        let threads = RefCell::new(Vec::new());
        table.end_session_of(id, |thread| threads.borrow_mut().push(*thread));
        threads.into_inner()
    };
    for id in [child, init] {
        assert_eq!(ended_by(&mut table, id), [], "{id} isn't the first of a session with others");
    }
    table.finish(child, DONE);
    assert_eq!(ended_by(&mut table, shell), [orphan.get()]);
    assert_eq!(table.ordered_end(orphan), Some(ExitStatus::Terminated));
    assert_eq!(table.ordered_end(foreign), None);
}

#[test]
fn ctrl_backslash_ends_the_session_except_the_shell() {
    let (mut table, init, shell) = with_shell();
    let other_shell = start_as(&mut table, leader_of(init, false));
    start(&mut table, Parent::Process(other_shell));
    let hidden = start_as(&mut table, leader_of(shell, false));
    let front = start_as(&mut table, leader_of(shell, true));
    let ended = interrupted(|interrupt| table.interrupt_session(MACHINE, interrupt));
    assert_eq!(ended, [hidden.get(), front.get()]);
    let mut empty = Table::EMPTY;
    assert!(!empty.interrupt_session(MACHINE, |_| {}), "nobody has the terminal");
}

#[test]
fn only_the_front_and_the_group_before_it_can_hand_over_the_foreground() {
    let (mut table, init, shell) = with_shell();
    let hidden = start_as(&mut table, leader_of(shell, false));
    let relations = leader_of(hidden, true);
    assert_eq!(table.reserve(relations, "p"), Err(Refusal::NotPermitted));
    let front = start_as(&mut table, leader_of(shell, true));
    let inner = start_as(&mut table, leader_of(front, true));
    assert_eq!(table.reserve(leader_of(shell, true), "p"), Err(Refusal::NotPermitted));
    table.finish(inner, DONE);
    assert!(table.is_in_foreground(MACHINE, front));
    let failed = table.reserve(leader_of(shell, true), "p").unwrap();
    assert!(table.can_start(failed));
    assert!(table.is_in_foreground(MACHINE, front), "nothing changes before the start");
    let deeper = start_as(&mut table, leader_of(front, true));
    assert!(!table.can_start(failed), "the shell is two groups away now");
    table.cancel(failed);
    assert!(table.is_in_foreground(MACHINE, deeper));
    start_as(&mut table, leader_of(init, true));
    assert!(!table.is_in_foreground(MACHINE, deeper));
}

#[test]
fn processes_are_listed_in_the_order_of_their_ids() {
    let (mut table, init, shell) = with_shell();
    let first = start(&mut table, Parent::Process(shell));
    table.finish(first, DONE);
    table.release(Parent::Process(shell), first);
    let relations = leader_of(shell, false);
    let last = table.reserve(relations, "caf\u{e9} 1").unwrap();
    let mut entries = Vec::new();
    let mut id = 0;
    while let Some(entry) = table.next_after(id) {
        id = entry.id;
        entries.push((entry.id, entry.parent, entry.group, entry.pages, entry.state));
    }
    let running = ProcessState::Running as u32;
    let [init, shell, last] = [init, shell, last].map(ProcessId::get);
    let expected = [
        (init, 0, init, 5, running),
        (shell, init, shell, 5, running),
        (last, shell, last, 0, running),
    ];
    assert_eq!(entries, expected);
    assert_eq!(table.next_after(last - 1).unwrap().name(), Some("caf\u{e9} 1"));
    assert_eq!(table.next_after(u64::MAX), None);
    table.finish(ProcessId::from_number(last), DONE);
    assert_eq!(table.next_after(shell).unwrap().state, ProcessState::Ended as u32);
}

fn as_user(parent: ProcessId, user: u32) -> Relations {
    Relations { user: Some(user), ..Relations::child_of(Parent::Process(parent)) }
}

#[test]
fn only_the_system_chooses_users_and_sessions() {
    let (mut table, init, shell) = with_shell();
    let login = start_as(&mut table, Relations { session: Session::New, ..as_user(shell, USER) });
    let identity = Identity { user: USER, started_by: SYSTEM_USER, charged_to: USER };
    assert_eq!(table.identity_of(login), identity);
    let child = start(&mut table, Parent::Process(login));
    assert_eq!(table.identity_of(child), Identity { started_by: USER, ..identity });
    let of_child = Relations::child_of(Parent::Process(child));
    for session in [Session::New, Session::Of(login), Session::Of(shell)] {
        let refused = table.reserve(Relations { session, ..of_child }, "p");
        assert_eq!(refused, Err(Refusal::NotPermitted), "{session:?}");
    }
    for user in [USER, SYSTEM_USER] {
        assert_eq!(table.reserve(as_user(child, user), "p"), Err(Refusal::NotPermitted));
    }

    let of_init = Relations::child_of(Parent::Process(init));
    let joined = start_as(&mut table, Relations { session: Session::Of(login), ..of_init });
    let no_first = Relations { session: Session::Of(joined), ..of_init };
    assert_eq!(table.reserve(no_first, "p"), Err(Refusal::NotPermitted));
    let threads = RefCell::new(Vec::new());
    table.end_session_of(login, |thread| threads.borrow_mut().push(*thread));
    assert_eq!(threads.into_inner(), [child.get(), joined.get()], "whoever they run as");
    table.finish(login, DONE);
    let late = Relations { session: Session::Of(login), ..of_init };
    assert_eq!(table.reserve(late, "p"), Err(Refusal::NotPermitted));
}

#[test]
fn a_program_can_run_as_the_owner_of_its_file_for_whoever_starts_it() {
    let (mut table, _, shell) = with_shell();
    let login = start_as(&mut table, as_user(shell, USER));
    let of_login = Relations::child_of(Parent::Process(login));
    let admin = start_as(&mut table, Relations { runs_as: Some(SYSTEM_USER), ..of_login });
    let identity = Identity { user: SYSTEM_USER, started_by: USER, charged_to: USER };
    assert_eq!(table.identity_of(admin), identity);
    let below = start(&mut table, Parent::Process(admin));
    let expected = Identity { started_by: SYSTEM_USER, ..identity };
    assert_eq!(table.identity_of(below), expected, "the user's limits still count");
    let other = start_as(&mut table, as_user(admin, USER + 1));
    assert_eq!(table.identity_of(other).charged_to, USER + 1);
}

#[test]
fn a_user_has_a_share_of_the_processes() {
    let (mut table, _, shell) = with_shell();
    let login = start_as(&mut table, as_user(shell, USER));
    let runner = start(&mut table, Parent::Process(login));
    let of_runner =
        Relations { runs_as: Some(SYSTEM_USER), ..Relations::child_of(Parent::Process(runner)) };
    let mut parents = vec![login, runner];
    while parents.len() < USER_PROCESSES {
        let parent = parents[parents.len() / 8];
        parents
            .push(start_as(&mut table, Relations { parent: Parent::Process(parent), ..of_runner }));
    }
    let last = *parents.last().unwrap();
    let too_many = Relations::child_of(Parent::Process(last));
    assert_eq!(table.reserve(too_many, "p"), Err(Refusal::LimitReached));
    start_as(&mut table, as_user(shell, USER + 1));
    start(&mut table, Parent::Process(shell));
    let parent = table.finish(last, DONE);
    assert_eq!(parent, None);
    assert_eq!(table.reserve(as_user(shell, USER), "p"), Err(Refusal::LimitReached), "it counts");
}

#[test]
fn users_can_end_only_their_own_programs() {
    let (mut table, init, shell) = with_shell();
    let login = start_as(&mut table, as_user(shell, USER));
    let own = start_as(&mut table, as_user(shell, USER));
    let foreign = start_as(&mut table, as_user(shell, USER + 1));
    let admin =
        Relations { runs_as: Some(SYSTEM_USER), ..Relations::child_of(Parent::Process(login)) };
    let admin = start_as(&mut table, admin);
    let cases = [(own, true), (login, true), (foreign, false), (admin, false), (init, false)];
    for (target, expected) in cases {
        assert_eq!(table.may_end(login, target), Some(expected), "{target}");
    }
    for (target, expected) in [(own, true), (foreign, true), (init, false)] {
        assert_eq!(table.may_end(shell, target), Some(expected), "{target}");
    }
}

/// A shell in a window, and a program that it has in front.
fn with_window(table: &mut Table, desktop: ProcessId) -> (ProcessId, ProcessId) {
    let relations =
        Relations { own_terminal: Some(WINDOW), user: Some(USER), ..leader_of(desktop, false) };
    let shell = start_as(table, relations);
    (shell, start_as(table, leader_of(shell, true)))
}

const WINDOW: TerminalId = TerminalId::for_test(1);

#[test]
fn every_terminal_has_a_foreground_of_its_own() {
    let (mut table, _, desktop) = with_shell();
    let (shell, front) = with_window(&mut table, desktop);
    let first = start_as(&mut table, leader_of(desktop, true));
    assert!(table.is_in_foreground(WINDOW, front) && table.is_in_foreground(MACHINE, first));
    assert!(!table.is_in_foreground(MACHINE, front) && !table.is_in_foreground(WINDOW, first));
    let ended = interrupted(|interrupt| table.interrupt_group(WINDOW, interrupt));
    assert_eq!(ended, [front.get()]);
    table.finish(front, ExitStatus::Interrupted);
    assert!(table.is_in_foreground(WINDOW, shell));
    assert_eq!(interrupted(|interrupt| table.interrupt_group(WINDOW, interrupt)), []);
    let hidden = start_as(&mut table, leader_of(shell, false));
    let again = start_as(&mut table, leader_of(shell, true));
    let ended = interrupted(|interrupt| table.interrupt_session(WINDOW, interrupt));
    assert_eq!(ended, [hidden.get(), again.get()], "neither the shell nor other terminals");

    let threads = RefCell::new(Vec::new());
    table.end_terminal(WINDOW, |thread| threads.borrow_mut().push(*thread));
    assert_eq!(threads.into_inner(), [shell.get(), hidden.get(), again.get()]);
    assert_eq!(table.ordered_end(first), None);
    table.finish(shell, ExitStatus::Terminated);
    assert!(!table.is_in_foreground(WINDOW, shell));
}

#[test]
fn users_can_only_give_away_a_window_that_nobody_uses() {
    let (mut table, _, desktop) = with_shell();
    let (shell, _) = with_window(&mut table, desktop);
    let give = |terminal| Relations { own_terminal: Some(terminal), ..leader_of(shell, false) };
    assert_eq!(table.reserve(give(WINDOW), "p"), Err(Refusal::NotPermitted));
    assert_eq!(table.reserve(give(MACHINE), "p"), Err(Refusal::NotPermitted));
    let other = TerminalId::for_test(2);
    let inner = start_as(&mut table, give(other));
    assert!(table.is_in_foreground(other, inner));
    assert_eq!(table.terminal(inner), other);
}

#[test]
fn ctrl_c_between_two_stages_of_a_pipeline_stops_it() {
    let (mut table, _, shell) = with_shell();
    let first = start_as(&mut table, leader_of(shell, true));
    let join =
        Relations { group: Group::OfChild(first), ..Relations::child_of(Parent::Process(shell)) };
    table.finish(first, DONE);
    assert!(table.is_in_foreground(MACHINE, shell));
    assert_eq!(interrupted(|interrupt| table.interrupt_group(MACHINE, interrupt)), []);
    assert_eq!(table.reserve(join, "p"), Err(Refusal::GroupInterrupted));
    let next = start_as(&mut table, leader_of(shell, true));
    assert!(table.is_in_foreground(MACHINE, next), "the next line isn't stopped");
}
