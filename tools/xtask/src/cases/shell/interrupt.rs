//! Ends programs from the keyboard and with `kill`, and the shell itself.

use std::thread;
use std::time::Duration;

use super::{CONTROL_BACKSLASH, CONTROL_C, CONTROL_D};
use crate::guest::Guest;
use crate::guest::session::Session;

/// Time for a program to start, after what was typed before it in the same line has been shown.
const START_TIME: Duration = Duration::from_millis(700);
/// Time to use up the process table.
const FILL_TIME: Duration = Duration::from_secs(8);

/// Runs itself in the background until no process can be started any more.
pub const FILL_SCRIPT: &str = "\
sleep 1000 &
sleep 1000 &
sleep 1000 &
sleep 1000 &
sleep 1000 &
sleep 1000 &
sleep 1000 &
sleep 1000 &
sh /fill &
sleep 1000
";

/// After an interrupted command: its status, and that only `init`, the shell and `ps` run.
const NOTHING_LEFT: &str = "\
/$ echo $?; ps > list; wc -l list
130
4 list
/$";

/// The first programs after `init` and the shell are 3, 4 and so on. Ending 3 leaves shell 4 behind,
/// which has given the terminal to 5 and waits for it.
const LEFT_SHELL: &str = "\
/$ V=kept
/$ sh -c sh
/$ sh -c 'kill 3; sleep 100'
Terminated
/$ echo $V; kill 4; echo $?
kept
0
/$";

const FULL_TABLE: &str = "\
/$ sh -c ls; echo $?
sh: ls: too many processes, open files, pipes or sockets
126
/$ ls /bin | head -n 1
access
/$";

pub fn exercise(guest: &mut Guest) -> Result<(), String> {
    let mut session = Session::start(guest)?;
    session.play(guest, LEFT_SHELL)?;
    session.send(CONTROL_BACKSLASH)?;
    session.expect_end(guest, "/$ ")?;
    session.play(guest, "/$ echo 'echo go; sleep 100; echo never' > script\n/$")?;
    for command in ["yes", "yes | cat | cat"] {
        session.send(format!("{command}\r").as_bytes())?;
        session.expect_end(guest, "y\ny\ny\n")?;
        session.send(CONTROL_C)?;
        session.expect_end(guest, "^C\n/$ ")?;
        session.play(guest, NOTHING_LEFT)?;
    }
    session.send(b"cat\rtyped\r")?;
    session.expect_end(guest, "typed\ntyped\n")?;
    interrupt(guest, &mut session)?;
    for command in [
        "echo go; sleep 100",
        "echo go; sleep 100 | cat",
        "echo go; sleep 100 < script > out 2> errors",
        "sh script; echo never",
    ] {
        session.send(format!("{command}\r").as_bytes())?;
        session.expect(guest, &format!("{command}\ngo\n"))?;
        thread::sleep(START_TIME);
        interrupt(guest, &mut session)?;
    }
    outlive_a_script(guest, &mut session)?;
    end_session(guest, &mut session)?;
    session.play(guest, include_str!("kill.txt"))?;
    restart_shell(guest, &mut session)
}

fn interrupt(guest: &mut Guest, session: &mut Session) -> Result<(), String> {
    session.send(CONTROL_C)?;
    session.expect(guest, "^C\n/$ ")?;
    session.play(guest, NOTHING_LEFT)
}

/// What a script leaves behind must not keep the terminal, or the shell couldn't read any more.
fn outlive_a_script(guest: &mut Guest, session: &mut Session) -> Result<(), String> {
    session.play(guest, "/$ V=set; sh -c 'sleep 100 &'\n<id>\n/$ echo $V\nset\n/$")?;
    session.send(CONTROL_BACKSLASH)?;
    session.expect_end(guest, "/$ ")?;
    session.play(guest, "/$ echo $V; ps > list; wc -l list\nset\n4 list\n/$")
}

/// Ctrl+\ also ends what runs in the background. As for Ctrl+C, the shell needs no message for that.
fn end_session(guest: &mut Guest, session: &mut Session) -> Result<(), String> {
    session.play(guest, "/$ sleep 100 &\n<id>\n/$")?;
    session.send(b"echo go; sleep 100\r")?;
    session.expect(guest, "echo go; sleep 100\ngo\n")?;
    thread::sleep(START_TIME);
    session.send(CONTROL_BACKSLASH)?;
    session.expect(guest, "^\\\n/$ ")?;
    session.play(guest, "/$ ps > list; wc -l list\n4 list\n/$")
}

fn restart_shell(guest: &mut Guest, session: &mut Session) -> Result<(), String> {
    const RESTARTED: &str = "init: the shell ended, starting it again\n/$ ";
    // It ends together with the shell, because no other shell could end it.
    session.play(guest, "/$ cd bin; sleep 100 &\n<id>\n/bin$")?;
    session.send(b"exit 3\r")?;
    session.expect(guest, &format!("exit 3\n{RESTARTED}"))?;
    session.send(CONTROL_D)?;
    session.expect(guest, &format!("\n{RESTARTED}"))?;
    session.play(guest, "/$ echo $?; ps > list; wc -l list\n0\n4 list\n/$")
}

/// The kernel keeps places in the process table for the shell, so it can still run commands.
pub fn exercise_full_table(guest: &mut Guest) -> Result<(), String> {
    let mut session = Session::start(guest)?;
    session.play(guest, "/$ sh fill 2> log &\n<id>\n/$")?;
    thread::sleep(FILL_TIME);
    session.play(guest, FULL_TABLE)?;
    session.send(CONTROL_BACKSLASH)?;
    session.expect_end(guest, "/$ ")?;
    session.play(guest, "/$ ls\nbin\nfill\nhome\nlog\nsystem\n/$ ps > list; wc -l list\n4 list\n/$")
}
