//! A running machine and what its serial log says about the guest's progress.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ChildStdin;
use std::thread;
use std::time::{Duration, Instant};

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

/// QEMU has ended once this is dropped.
pub struct Guest {
    machine: Machine,
    serial_log: PathBuf,
    /// For each wait.
    time_limit: Duration,
}

impl Guest {
    pub fn new(machine: Machine, serial_log: &Path, time_limit: Duration) -> Self {
        Self { machine, serial_log: serial_log.to_owned(), time_limit }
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
        let mut deadline = Instant::now() + self.time_limit;
        let mut is_reporting = false;
        loop {
            // Taken before the log is read, so the log is complete if the process has ended.
            let exit_status = self.machine.exit_status()?;
            let raw = fs::read(&self.serial_log)
                .map_err(|error| format!("cannot read {}: {error}", self.serial_log.display()))?;
            let progress = progress(&serial::finished_lines(&raw));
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
        let directory = std::env::temp_dir().join(format!("xtask-{}-{name}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let serial_log = directory.join("serial.log");
        fs::write(&serial_log, log).unwrap();
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        let errors = File::create(directory.join("qemu.log")).unwrap();
        let machine = Machine::start(command, errors).unwrap();
        let mut guest = Guest::new(machine, &serial_log, Duration::from_millis(300));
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
