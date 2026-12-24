//! Keeps a program from outliving `xtask`, even if `xtask` is killed with SIGKILL.
//!
//! `xtask` starts itself again as a supervisor, which starts the program and passes its own
//! standard input on to it. The other end of that pipe is held by `xtask` alone, so the operating
//! system closes it however `xtask` ends, and the supervisor then kills the program. As its parent
//! the supervisor always has the right process: the process id can't be reused before `wait`.

use std::env;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{ChildStdin, Command, ExitCode, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

pub const SUBCOMMAND: &str = "supervise";

const EXIT_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Wraps `command` in a supervisor. It ends when its standard input is closed or when the program
/// ends, whose exit code it passes on.
pub fn wrap(command: &Command) -> Result<Command, String> {
    let executable =
        env::current_exe().map_err(|error| format!("cannot find the xtask executable: {error}"))?;
    let mut supervisor = Command::new(executable);
    supervisor.arg(SUBCOMMAND).arg(command.get_program()).args(command.get_args());
    // A signal sent to the whole process group of `xtask` must not take the supervisor with it.
    supervisor.process_group(0);
    Ok(supervisor)
}

/// The supervisor process.
pub fn run(program: OsString, arguments: Vec<OsString>) -> Result<ExitCode, String> {
    let name = program.display();
    let mut child = Command::new(&program)
        .args(arguments)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|error| format!("cannot start {name}: {error}"))?;
    let child_input = child.stdin.take().expect("stdin was requested as a pipe");
    let (sender, input_closed) = mpsc::channel();
    thread::spawn(move || relay(child_input, sender));
    loop {
        let status = child.try_wait().map_err(|error| format!("cannot query {name}: {error}"))?;
        if let Some(status) = status {
            let code = status.code().and_then(|code| u8::try_from(code).ok());
            return code.map(ExitCode::from).ok_or_else(|| format!("{name} ended with {status}"));
        }
        match input_closed.recv_timeout(EXIT_POLL_INTERVAL) {
            Err(RecvTimeoutError::Timeout) => {}
            Ok(()) | Err(RecvTimeoutError::Disconnected) => {
                child
                    .kill()
                    .and_then(|()| child.wait())
                    .map_err(|error| format!("cannot stop {name}: {error}"))?;
                return Ok(ExitCode::SUCCESS);
            }
        }
    }
}

/// Copies standard input to the program and reports when it closes. A program that stops reading
/// doesn't end this, because the end of the input still has to be noticed.
fn relay(program_input: ChildStdin, input_closed: Sender<()>) {
    let mut program_input = Some(program_input);
    let mut buffer = [0; 4096];
    loop {
        match io::stdin().read(&mut buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Ok(0) | Err(_) => break,
            Ok(length) => {
                if let Some(input) = &mut program_input
                    && input.write_all(&buffer[..length]).is_err()
                {
                    program_input = None;
                }
            }
        }
    }
    // The receiver is gone only if the supervisor is already ending.
    let _ended = input_closed.send(());
}
