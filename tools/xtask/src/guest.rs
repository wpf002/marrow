//! A running machine and what its serial log says about the guest's progress.

pub mod session;

use std::io::{self, Read};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ChildStdin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use std::{env, fs, process, thread};

use crate::qemu::Machine;
use crate::{qmp, serial};

const POLL_INTERVAL: Duration = Duration::from_millis(50);
/// Lets the rest of a panic message reach the log before the machine is stopped.
const FAILURE_GRACE: Duration = Duration::from_millis(500);
/// How long the guest may take from the first line of a panic report to the last. It draws the
/// report on the screen in between.
const REPORT_TIME_LIMIT: Duration = Duration::from_secs(30);

/// How far the guest has come.
#[derive(Debug, PartialEq, Eq)]
pub enum Progress {
    Running,
    /// In the middle of the panic report that the case expects.
    Reporting,
    Done,
    /// This line rules out a pass.
    Failed(String),
}

/// The path of a socket, which is removed when this is dropped. It isn't among the files of the case,
/// because the operating system allows only about 100 characters.
pub struct SocketPath(PathBuf);

impl SocketPath {
    pub fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let number = COUNT.fetch_add(1, Ordering::Relaxed);
        Self(env::temp_dir().join(format!("marrow-{}-{number}.sock", process::id())))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for SocketPath {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.0)
            && error.kind() != io::ErrorKind::NotFound
        {
            eprintln!("cannot remove {}: {error}", self.0.display());
        }
    }
}

/// QEMU has ended once this is dropped. The fields are dropped in the order written here.
pub struct Guest {
    machine: Machine,
    serial_socket: SocketPath,
    serial_log: PathBuf,
    /// For each wait.
    time_limit: Duration,
}

impl Guest {
    pub fn new(
        machine: Machine,
        serial_log: &Path,
        serial_socket: SocketPath,
        time_limit: Duration,
    ) -> Self {
        Self { machine, serial_socket, serial_log: serial_log.to_owned(), time_limit }
    }

    /// Connects to the serial port. What is written to the stream arrives there as typed.
    pub fn connect_serial(&self) -> Result<UnixStream, String> {
        let describe = |error: io::Error| format!("cannot connect to the serial port: {error}");
        let input = UnixStream::connect(self.serial_socket.path()).map_err(describe)?;
        let mut output = input.try_clone().map_err(describe)?;
        // The log has the output already. QEMU would stop the guest if nobody took this copy.
        thread::spawn(move || {
            let mut buffer = [0; 4096];
            while output.read(&mut buffer).is_ok_and(|count| count > 0) {}
        });
        Ok(input)
    }

    pub fn qmp(&mut self) -> Result<&mut qmp::Client<ChildStdin>, String> {
        self.machine.qmp.connect()?;
        Ok(&mut self.machine.qmp)
    }

    /// Waits until this line is on serial. Any failure line ends the wait as an error.
    pub fn wait_for_line(&mut self, expected: &str) -> Result<(), String> {
        self.wait(|lines| match serial::first_failure(lines) {
            Some(failure) => Progress::Failed(failure.to_owned()),
            None if lines.iter().any(|line| line == expected) => Progress::Done,
            None => Progress::Running,
        })
        .map_err(|error| format!("waiting for {expected:?}: {error}"))
    }

    /// Waits until at least `count` lines on serial contain `text`. Any failure line ends the wait as
    /// an error.
    pub fn wait_for_lines_with(&mut self, text: &str, count: usize) -> Result<(), String> {
        self.wait(|lines| match serial::first_failure(lines) {
            Some(failure) => Progress::Failed(failure.to_owned()),
            None if lines.iter().filter(|line| line.contains(text)).count() >= count => {
                Progress::Done
            }
            None => Progress::Running,
        })
        .map_err(|error| format!("waiting for {count} lines with {text:?}: {error}"))
    }

    /// Waits until `progress` calls the finished lines of the serial log done.
    pub fn wait(&mut self, progress: impl Fn(&[String]) -> Progress) -> Result<(), String> {
        self.wait_for_output(|raw| progress(&serial::finished_lines(raw)))
    }

    /// Waits until `progress` calls the raw serial log done.
    pub fn wait_for_output(
        &mut self,
        mut progress: impl FnMut(&[u8]) -> Progress,
    ) -> Result<(), String> {
        let mut deadline = Instant::now() + self.time_limit;
        let mut is_reporting = false;
        loop {
            // Taken before the log is read, so the log is complete if the process has ended.
            let exit_status = self.machine.exit_status()?;
            let raw = fs::read(&self.serial_log)
                .map_err(|error| format!("cannot read {}: {error}", self.serial_log.display()))?;
            let progress = progress(&raw);
            if let Progress::Failed(failure) = progress {
                thread::sleep(FAILURE_GRACE);
                return Err(format!("the guest reported {failure:?}"));
            }
            if let Some(status) = exit_status {
                return Err(format!("QEMU ended early with {status}"));
            }
            if progress == Progress::Done {
                return Ok(());
            }
            if progress == Progress::Reporting && !is_reporting {
                is_reporting = true;
                deadline = deadline.min(Instant::now() + REPORT_TIME_LIMIT);
            }
            if Instant::now() >= deadline {
                return Err(if is_reporting {
                    "the guest did not finish its panic report".to_owned()
                } else {
                    format!("the guest was not done after {} s", self.time_limit.as_secs())
                });
            }
            thread::sleep(POLL_INTERVAL);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::process::Command;

    use super::*;

    /// Like the supervisor, this ends when its standard input is closed.
    const RUNS_ON: &str = "exec cat";

    /// Waits on a stand-in process whose serial log already holds `log`.
    fn wait(name: &str, script: &str, log: &str) -> Result<(), String> {
        let directory = env::temp_dir().join(format!("xtask-{}-{name}", process::id()));
        fs::create_dir_all(&directory).unwrap();
        let serial_log = directory.join("serial.log");
        fs::write(&serial_log, log).unwrap();
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        let errors = File::create(directory.join("qemu.log")).unwrap();
        let machine = Machine::start(command, errors).unwrap();
        let mut guest =
            Guest::new(machine, &serial_log, SocketPath::new(), Duration::from_millis(300));
        let result = guest.wait_for_line("[info] boot complete");
        drop(guest);
        fs::remove_dir_all(&directory).unwrap();
        result
    }

    #[test]
    fn the_completion_line_ends_the_wait() {
        assert_eq!(wait("complete", RUNS_ON, "[info] boot complete\r\n"), Ok(()));
    }

    #[test]
    fn silence_and_unfinished_lines_time_out() {
        let error = wait("silent", RUNS_ON, "[info] boot complete").unwrap_err();
        assert!(error.contains(": the guest was not done after"), "{error}");
    }

    #[test]
    fn a_failure_line_wins_over_the_completion_line() {
        let log = "[error] disk\n[info] boot complete\n";
        let error = wait("failure", RUNS_ON, log).unwrap_err();
        assert!(error.ends_with(": the guest reported \"[error] disk\""), "{error}");
    }

    #[test]
    fn an_early_exit_is_reported_with_its_status() {
        let error = wait("exit", "exit 3", "[loader] start\n").unwrap_err();
        assert!(error.ends_with(": QEMU ended early with exit status: 3"), "{error}");
    }
}
