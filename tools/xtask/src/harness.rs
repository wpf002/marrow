//! Boots the image once per test case and judges the serial log and the screen.

use std::fs::{self, File};
use std::io;
use std::path::{self, Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use crate::qemu::{self, Machine};
use crate::{ppm, screen, serial};

const POLL_INTERVAL: Duration = Duration::from_millis(50);
/// Lets the rest of a panic message reach the log before the machine is stopped.
const FAILURE_GRACE: Duration = Duration::from_millis(500);
const REPORTED_LINES: usize = 25;

#[derive(Debug, PartialEq, Eq)]
pub struct TestOptions {
    pub image: PathBuf,
    pub artifacts: PathBuf,
    /// Replaces the limit of every case.
    pub time_limit: Option<Duration>,
}

pub struct TestCase {
    pub name: &'static str,
    pub time_limit: Duration,
    /// The screen is captured once this line is on serial.
    pub completion_line: &'static str,
    pub check: fn(&Evidence) -> Result<(), String>,
}

/// What a booted machine left behind.
pub struct Evidence {
    pub serial: Vec<String>,
    pub screen: Vec<String>,
}

/// Runs every case, also after a failure, and fails if any of them did.
pub fn run_all(cases: &[TestCase], options: &TestOptions) -> Result<(), String> {
    let firmware = qemu::firmware()?;
    let mut failures = 0;
    for case in cases {
        println!("test {} ...", case.name);
        let started = Instant::now();
        let outcome = run_case(case, options, &firmware);
        let seconds = started.elapsed().as_secs_f64();
        match outcome {
            Ok(()) => println!("test {} passed in {seconds:.1} s", case.name),
            Err(error) => {
                failures += 1;
                println!("test {} FAILED in {seconds:.1} s: {error}", case.name);
            }
        }
    }
    if failures == 0 { Ok(()) } else { Err(format!("{failures} of {} tests failed", cases.len())) }
}

fn run_case(case: &TestCase, options: &TestOptions, firmware: &Path) -> Result<(), String> {
    let files = CaseFiles::prepare(&options.artifacts.join(case.name), &options.image)?;
    let time_limit = options.time_limit.unwrap_or(case.time_limit);
    let outcome = capture(case, &files, firmware, time_limit)
        .and_then(|evidence| {
            (case.check)(&evidence)
                .map_err(|error| format!("{error}\n{}", describe("screen", &evidence.screen)))
        })
        .map_err(|error| format!("{error}\n{}", files.describe_logs()));
    let cleanup = remove_if_present(&files.disk);
    outcome.and(cleanup)
}

/// Boots the machine, waits for the completion line and captures the screen. QEMU has ended when
/// this returns, whatever the result.
fn capture(
    case: &TestCase,
    files: &CaseFiles,
    firmware: &Path,
    time_limit: Duration,
) -> Result<Evidence, String> {
    let command = qemu::headless_command(firmware, &files.disk, &files.serial)?;
    let mut machine = Machine::start(command, create(&files.qemu_log)?)?;
    wait_for_line(&mut machine, &files.serial, case.completion_line, time_limit)?;
    machine.qmp.connect()?;
    machine.qmp.screendump(&files.screen)?;
    drop(machine);

    let serial = serial::lines(&read(&files.serial)?);
    if let Some(failure) = serial::first_failure(&serial) {
        return Err(format!("the guest reported {failure:?}"));
    }
    let image = ppm::parse(&read(&files.screen)?)?;
    Ok(Evidence { serial, screen: screen::decode(&image, font::glyph) })
}

fn wait_for_line(
    machine: &mut Machine,
    serial_log: &Path,
    expected: &str,
    time_limit: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + time_limit;
    loop {
        // Taken before the log is read, so the log is complete if the process has ended.
        let exit_status = machine.exit_status()?;
        let lines = serial::finished_lines(&read(serial_log)?);
        if let Some(failure) = serial::first_failure(&lines) {
            thread::sleep(FAILURE_GRACE);
            return Err(format!("the guest reported {failure:?}"));
        }
        if let Some(status) = exit_status {
            return Err(format!("QEMU ended early with {status}"));
        }
        if lines.iter().any(|line| line == expected) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "timed out after {} s waiting for {expected:?}",
                time_limit.as_secs()
            ));
        }
        thread::sleep(POLL_INTERVAL);
    }
}

struct CaseFiles {
    disk: PathBuf,
    serial: PathBuf,
    screen: PathBuf,
    qemu_log: PathBuf,
}

impl CaseFiles {
    /// Copies the image into `directory` and clears what an earlier run left there.
    fn prepare(directory: &Path, image: &Path) -> Result<Self, String> {
        let directory = path::absolute(directory)
            .map_err(|error| format!("cannot resolve {}: {error}", directory.display()))?;
        fs::create_dir_all(&directory)
            .map_err(|error| format!("cannot create {}: {error}", directory.display()))?;
        let files = Self {
            disk: directory.join("disk.img"),
            serial: directory.join("serial.log"),
            screen: directory.join("screen.ppm"),
            qemu_log: directory.join("qemu.log"),
        };
        remove_if_present(&files.screen)?;
        create(&files.serial)?;
        fs::copy(image, &files.disk)
            .map_err(|error| format!("cannot copy {}: {error}", image.display()))?;
        Ok(files)
    }

    fn describe_logs(&self) -> String {
        [("serial log", &self.serial), ("QEMU messages", &self.qemu_log)]
            .map(|(title, path)| match read(path) {
                Ok(raw) => describe(title, &serial::lines(&raw)),
                Err(error) => error,
            })
            .join("\n")
    }
}

/// Formats the last non-empty lines under a heading.
fn describe(title: &str, lines: &[String]) -> String {
    let filled: Vec<&String> = lines.iter().filter(|line| !line.is_empty()).collect();
    if filled.is_empty() {
        return format!("{title}: empty");
    }
    let mut text = format!("{title}, last lines:");
    for line in &filled[filled.len().saturating_sub(REPORTED_LINES)..] {
        text.push_str("\n  | ");
        text.push_str(line);
    }
    text
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
}

fn create(path: &Path) -> Result<File, String> {
    File::create(path).map_err(|error| format!("cannot create {}: {error}", path.display()))
}

fn remove_if_present(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            Err(format!("cannot remove {}: {error}", path.display()))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    const EXPECTED: &str = "[info] boot complete";

    /// Waits on a stand-in process whose serial log already holds `log`.
    fn wait(name: &str, script: &str, log: &str) -> Result<(), String> {
        let directory = std::env::temp_dir().join(format!("xtask-{}-{name}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let serial_log = directory.join("serial.log");
        fs::write(&serial_log, log).unwrap();
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        let errors = create(&directory.join("qemu.log")).unwrap();
        let mut machine = Machine::start(command, errors).unwrap();
        let result = wait_for_line(&mut machine, &serial_log, EXPECTED, Duration::from_millis(300));
        drop(machine);
        fs::remove_dir_all(&directory).unwrap();
        result
    }

    #[test]
    fn the_completion_line_ends_the_wait() {
        assert_eq!(wait("complete", "exec sleep 30", "[info] boot complete\r\n"), Ok(()));
    }

    #[test]
    fn silence_and_unfinished_lines_time_out() {
        let error = wait("silent", "exec sleep 30", "[info] boot complete").unwrap_err();
        assert!(error.starts_with("timed out after"), "{error}");
    }

    #[test]
    fn a_failure_line_wins_over_the_completion_line() {
        let log = "[error] disk\n[info] boot complete\n";
        let error = wait("failure", "exec sleep 30", log).unwrap_err();
        assert_eq!(error, "the guest reported \"[error] disk\"");
    }

    #[test]
    fn an_early_exit_is_reported_with_its_status() {
        let error = wait("exit", "exit 3", "[loader] start\n").unwrap_err();
        assert_eq!(error, "QEMU ended early with exit status: 3");
    }

    #[test]
    fn reports_keep_only_the_last_filled_lines() {
        let lines: Vec<String> =
            (0..30).flat_map(|index| [format!("line {index}"), String::new()]).collect();
        let text = describe("serial log", &lines);
        assert_eq!(text.lines().count(), 1 + REPORTED_LINES);
        assert!(text.starts_with("serial log, last lines:\n  | line 5\n"));
        assert!(text.ends_with("line 29"));
        assert_eq!(describe("serial log", &[]), "serial log: empty");
    }
}
