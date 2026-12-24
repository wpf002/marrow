//! Boots the image once per test case and judges the serial log and the screen.

use std::fs::{self, File};
use std::io;
use std::path::{self, Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use crate::fault::{self, ExpectedFault};
use crate::qemu::{self, Machine, Setup};
use crate::{ppm, screen, serial};

const POLL_INTERVAL: Duration = Duration::from_millis(50);
/// Lets the rest of a panic message reach the log before the machine is stopped.
const FAILURE_GRACE: Duration = Duration::from_millis(500);
/// How long the guest may take from the first line of a panic report to the last. It draws the
/// report on the screen in between.
const REPORT_TIME_LIMIT: Duration = Duration::from_secs(30);
const REPORTED_LINES: usize = 25;

#[derive(Debug, PartialEq, Eq)]
pub struct TestOptions {
    /// The image as it is released.
    pub image: PathBuf,
    /// The same image with a kernel that contains the guest tests.
    pub guest_test_image: PathBuf,
    pub artifacts: PathBuf,
    /// Replaces the limit of every case.
    pub time_limit: Option<Duration>,
}

pub struct TestCase {
    pub name: &'static str,
    /// The guest test to run. Without one the case boots the released image.
    pub guest_test: Option<&'static str>,
    /// A size as QEMU's `-m` takes it.
    pub memory: &'static str,
    pub time_limit: Duration,
    pub expectation: Expectation,
}

/// How a case must end. The screen is captured at that point.
pub enum Expectation {
    /// This line is on serial, and no failure line is.
    Completion { line: &'static str, check: fn(&Evidence) -> Result<(), String> },
    /// The kernel reports exactly this fault and stops.
    Fault(ExpectedFault),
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
    let image = match case.guest_test {
        Some(_) => &options.guest_test_image,
        None => &options.image,
    };
    let files = CaseFiles::prepare(&options.artifacts.join(case.name), image)?;
    let time_limit = options.time_limit.unwrap_or(case.time_limit);
    let outcome = capture(case, &files, firmware, time_limit)
        .and_then(|evidence| {
            judge(case, &evidence)
                .map_err(|error| format!("{error}\n{}", describe("screen", &evidence.screen)))
        })
        .map_err(|error| format!("{error}\n{}", files.describe_logs()));
    let cleanup = remove_if_present(&files.disk);
    outcome.and(cleanup)
}

fn judge(case: &TestCase, evidence: &Evidence) -> Result<(), String> {
    match &case.expectation {
        Expectation::Completion { check, .. } => match serial::first_failure(&evidence.serial) {
            Some(failure) => Err(format!("the guest reported {failure:?}")),
            None => check(evidence),
        },
        Expectation::Fault(expected) => fault::check(expected, evidence),
    }
}

/// Boots the machine, waits until the guest is done and captures the screen. QEMU has ended when
/// this returns, whatever the result.
fn capture(
    case: &TestCase,
    files: &CaseFiles,
    firmware: &Path,
    time_limit: Duration,
) -> Result<Evidence, String> {
    let command = qemu::headless_command(&Setup {
        firmware,
        image: &files.disk,
        serial_log: &files.serial,
        memory: case.memory,
        guest_test: case.guest_test,
    })?;
    let mut machine = Machine::start(command, create(&files.qemu_log)?)?;
    wait_for_guest(&mut machine, &files.serial, &case.expectation, time_limit)?;
    machine.qmp.connect()?;
    machine.qmp.screendump(&files.screen)?;
    drop(machine);

    let serial = serial::lines(&read(&files.serial)?);
    let image = ppm::parse(&read(&files.screen)?)?;
    Ok(Evidence { serial, screen: screen::decode(&image, font::glyph) })
}

/// How far the guest has come, judged by its serial log.
#[derive(Debug, PartialEq, Eq)]
enum Progress {
    Running,
    /// In the middle of the panic report that the case expects.
    Reporting,
    Done,
    /// This line rules out a pass.
    Failed(String),
}

fn progress(lines: &[String], expectation: &Expectation) -> Progress {
    let has_line = |expected: &str| lines.iter().any(|line| line == expected);
    let failure = serial::first_failure(lines);
    match expectation {
        Expectation::Completion { line, .. } => match failure {
            Some(failure) => Progress::Failed(failure.to_owned()),
            None if has_line(line) => Progress::Done,
            None => Progress::Running,
        },
        Expectation::Fault(_) => match failure {
            Some(failure) if !failure.starts_with(fault::PANIC_PREFIX) => {
                Progress::Failed(failure.to_owned())
            }
            Some(_) if has_line(fault::LAST_LINE) => Progress::Done,
            Some(_) => Progress::Reporting,
            None => match lines.iter().find(|line| line.starts_with(fault::TEST_PASSED_PREFIX)) {
                Some(line) => Progress::Failed(line.clone()),
                None => Progress::Running,
            },
        },
    }
}

fn wait_for_guest(
    machine: &mut Machine,
    serial_log: &Path,
    expectation: &Expectation,
    time_limit: Duration,
) -> Result<(), String> {
    let mut deadline = Instant::now() + time_limit;
    let mut is_reporting = false;
    loop {
        // Taken before the log is read, so the log is complete if the process has ended.
        let exit_status = machine.exit_status()?;
        let lines = serial::finished_lines(&read(serial_log)?);
        let progress = progress(&lines, expectation);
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
                format!("the guest was not done after {} s", time_limit.as_secs())
            });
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

    const COMPLETION: Expectation =
        Expectation::Completion { line: "[info] boot complete", check: |_| Ok(()) };
    const FAULT: Expectation =
        Expectation::Fault(ExpectedFault::Panic { message: "out of patience" });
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
        let errors = create(&directory.join("qemu.log")).unwrap();
        let mut machine = Machine::start(command, errors).unwrap();
        let result =
            wait_for_guest(&mut machine, &serial_log, &COMPLETION, Duration::from_millis(300));
        drop(machine);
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
        assert!(error.starts_with("the guest was not done after"), "{error}");
    }

    #[test]
    fn a_failure_line_wins_over_the_completion_line() {
        let log = "[error] disk\n[info] boot complete\n";
        let error = wait("failure", RUNS_ON, log).unwrap_err();
        assert_eq!(error, "the guest reported \"[error] disk\"");
    }

    #[test]
    fn an_early_exit_is_reported_with_its_status() {
        let error = wait("exit", "exit 3", "[loader] start\n").unwrap_err();
        assert_eq!(error, "QEMU ended early with exit status: 3");
    }

    #[test]
    fn a_fault_case_waits_for_the_end_of_the_report() {
        let after = |log: &str| progress(&serial::lines(log.as_bytes()), &FAULT);
        assert_eq!(after("[info] kernel\n[info] boot complete\n"), Progress::Running);
        assert_eq!(after("[info] kernel\n[panic] a.rs:1:1: b\n"), Progress::Reporting);
        assert_eq!(after("[panic] a.rs:1:1: b\n[panic] halted\n"), Progress::Done);
    }

    #[test]
    fn a_fault_case_ends_early_if_it_can_no_longer_pass() {
        for line in ["[error] nmi: no fault", "[loader] error: disk", "[info] test passed: nmi"] {
            let log = format!("[info] kernel\n{line}\n");
            let progress = progress(&serial::lines(log.as_bytes()), &FAULT);
            assert_eq!(progress, Progress::Failed(line.to_owned()));
        }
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
