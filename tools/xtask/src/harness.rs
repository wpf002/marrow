//! Boots the image once per test case and judges the serial log and the screen.

use std::fs::{self, File};
use std::io;
use std::num::NonZero;
use std::path::{self, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::evidence::Evidence;
use crate::fault::{self, ExpectedFault};
use crate::guest::{Guest, Progress, SocketPath};
use crate::qemu::{self, Machine, Setup};
use crate::rig::{BuildRig, Rig};
use crate::{ppm, root_volume, screen, serial};

/// How long the guest runs before the host looks again whether it is in user mode, and how often.
const USER_MODE_PAUSE: Duration = Duration::from_millis(7);
const USER_MODE_TRIES: usize = 500;
/// Lets the guest's clock advance by 2 ns for each instruction, and skip the time in which it idles.
const COUNT_INSTRUCTIONS: [&str; 2] = ["-icount", "shift=1,sleep=off,align=off"];
/// How long a kernel that wrongly reacts to an NMI gets to show it on serial.
const NMI_GRACE: Duration = Duration::from_millis(300);
const REPORTED_LINES: usize = 25;
/// The copy of the image in the directory of a case.
pub const DISK_FILE: &str = "disk.img";
/// The log of the boot that is judged.
pub const SERIAL_FILE: &str = "serial.log";
/// Every guest keeps one core busy. More at once would slow each other down on small hosts.
const MOST_PARALLEL_CASES: usize = 4;

#[derive(Debug, PartialEq, Eq)]
pub struct TestOptions {
    /// The image as it is released.
    pub image: PathBuf,
    /// The same image with a kernel that contains the guest tests.
    pub guest_test_image: PathBuf,
    pub artifacts: PathBuf,
    /// Replaces the limit of every case.
    pub time_limit: Option<Duration>,
    /// Runs only the case with this name.
    pub only: Option<String>,
}

pub struct TestCase {
    pub name: &'static str,
    /// The guest test to run. Without one the case boots the released image.
    pub guest_test: Option<&'static str>,
    /// As QEMU's `-machine` takes it.
    pub machine: &'static str,
    /// As QEMU's `-cpu` takes it.
    pub cpu: &'static str,
    /// A size as QEMU's `-m` takes it.
    pub memory: &'static str,
    /// How the machine is connected to the image, as QEMU's `-drive if=` takes it.
    pub image_interface: &'static str,
    /// What the machine has besides.
    pub rig: Option<BuildRig>,
    /// What the same machine must do before. After each of these, and before the boot that is
    /// judged, it is started anew with the disks as they are.
    pub earlier_boots: &'static [EarlierBoot],
    /// What the released system starts.
    pub startup: Startup,
    pub time_limit: Duration,
    /// The case measures time, so nothing else may run beside it.
    pub is_timed: bool,
    /// Without one there is no picture of the end.
    pub has_screen: bool,
    /// The guest's clock follows the instructions that it runs, so pauses of the host don't show.
    pub counts_instructions: bool,
    /// The host sends the guest an NMI after this.
    pub nmi_after: Option<NmiMoment>,
    /// A line that must be on serial besides what `expectation` asks for.
    pub required_line: Option<&'static str>,
    /// How the warnings start that must be on serial. Any other warning is a failure.
    pub warnings: &'static [&'static str],
    pub expectation: Expectation,
}

/// What `init` starts after the boot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Startup {
    /// A shell at the terminal of the machine, which runs as the system.
    Shell,
    /// What the image starts for its users.
    Login,
}

/// When the host sends an NMI.
pub enum NmiMoment {
    /// Once this line is on serial.
    Line(&'static str),
    /// Once this line is on serial and the processor is in user mode.
    LineInUserMode(&'static str),
}

/// A boot whose only purpose is what it leaves on the disks. It must not log a warning.
pub enum EarlierBoot {
    /// Of the image with the guest tests.
    Test { guest_test: &'static str, end: BootEnd },
    /// Of the released image. QEMU is killed as soon as this returns.
    Session(fn(&mut Guest) -> Result<(), String>),
}

/// When QEMU is killed.
pub enum BootEnd {
    /// After the guest test has passed.
    Passed,
    /// `delay` after as many lines as `count` with this text are on serial.
    PowerLoss { text: &'static str, count: usize, delay: Duration },
}

/// How a case must end. The screen is captured at that point.
pub enum Expectation {
    /// This line is on serial, and no failure line is.
    Completion { line: &'static str, check: fn(&Evidence) -> Result<(), String> },
    /// The kernel reports exactly this fault and stops. An NMI after the report changes nothing.
    Fault(ExpectedFault),
    /// The first failure line is this one, and it is the last line on serial.
    Error { line: &'static str, check: fn(&Evidence) -> Result<(), String> },
}

/// Runs every selected case, also after a failure, and fails if any of them did. Cases that measure
/// time run one by one after all others.
pub fn run_all<'a>(
    cases: impl Iterator<Item = &'a TestCase>,
    options: &TestOptions,
) -> Result<(), String> {
    let firmware = qemu::firmware()?;
    let is_selected = |case: &&TestCase| options.only.as_ref().is_none_or(|only| only == case.name);
    let (timed, untimed): (Vec<&TestCase>, Vec<&TestCase>) =
        cases.filter(is_selected).partition(|case| case.is_timed);
    let count = timed.len() + untimed.len();
    if count == 0 {
        return Err("no test case has that name".to_owned());
    }
    let run = |case: &TestCase| run_and_print(case, options, &firmware);
    let cores = thread::available_parallelism().map_or(1, NonZero::get);
    let failures = count_failures(&untimed, (cores / 2).clamp(1, MOST_PARALLEL_CASES), run)
        + count_failures(&timed, 1, run);
    if failures == 0 { Ok(()) } else { Err(format!("{failures} of {count} tests failed")) }
}

/// Calls `run` for every case, on `worker_count` threads that each take the next one left.
fn count_failures(
    cases: &[&TestCase],
    worker_count: usize,
    run: impl Fn(&TestCase) -> bool + Sync,
) -> usize {
    let next = AtomicUsize::new(0);
    let failures = AtomicUsize::new(0);
    thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                while let Some(case) = cases.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if !run(case) {
                        failures.fetch_add(1, Ordering::Relaxed);
                    }
                }
            });
        }
    });
    failures.into_inner()
}

/// Returns true if the case passed.
fn run_and_print(case: &TestCase, options: &TestOptions, firmware: &Path) -> bool {
    let started = Instant::now();
    let outcome = run_case(case, options, firmware);
    let seconds = started.elapsed().as_secs_f64();
    match &outcome {
        Ok(()) => println!("test {} passed in {seconds:.1} s", case.name),
        Err(error) => println!("test {} FAILED in {seconds:.1} s: {error}", case.name),
    }
    outcome.is_ok()
}

fn run_case(case: &TestCase, options: &TestOptions, firmware: &Path) -> Result<(), String> {
    let image = match case.guest_test {
        Some(_) => &options.guest_test_image,
        None => &options.image,
    };
    let directory = options.artifacts.join(case.name);
    let files = CaseFiles::prepare(&directory, image, case.earlier_boots.len())?;
    if case.guest_test.is_none() && case.startup == Startup::Shell {
        root_volume::start_shell(&files.disk)?;
    }
    let mut run = Run {
        case,
        files: &files,
        firmware,
        time_limit: options.time_limit.unwrap_or(case.time_limit),
        rig: case.rig.map(|build| build(&files.directory)).transpose()?,
    };
    let outcome = run.complete().map_err(|error| format!("{error}\n{}", files.describe_logs()));
    let cleanup = remove_if_present(&files.disk);
    outcome.and(cleanup)
}

struct Run<'a> {
    case: &'a TestCase,
    files: &'a CaseFiles,
    firmware: &'a Path,
    time_limit: Duration,
    rig: Option<Box<dyn Rig>>,
}

impl Run<'_> {
    fn complete(&mut self) -> Result<(), String> {
        for (number, (boot, log)) in
            (1..).zip(self.case.earlier_boots.iter().zip(&self.files.earlier_serials))
        {
            self.boot_before(boot, log).map_err(|error| format!("boot {number}: {error}"))?;
        }
        let evidence = self.capture()?;
        judge(self.case, &evidence)
            .map_err(|error| format!("{error}\n{}", describe("screen", &evidence.screen)))?;
        self.rig.as_mut().map_or(Ok(()), |rig| rig.verify())
    }

    fn boot_before(&self, boot: &EarlierBoot, serial_log: &Path) -> Result<(), String> {
        let guest_test = match boot {
            EarlierBoot::Test { guest_test, .. } => Some(*guest_test),
            EarlierBoot::Session(_) => None,
        };
        let mut guest = self.start(guest_test, serial_log)?;
        match boot {
            EarlierBoot::Session(exercise) => exercise(&mut guest)?,
            EarlierBoot::Test { guest_test, end: BootEnd::Passed } => {
                guest.wait_for_line(&format!("[info] test passed: {guest_test}"))?;
            }
            EarlierBoot::Test { end: BootEnd::PowerLoss { text, count, delay }, .. } => {
                guest.wait_for_lines_with(text, *count)?;
                thread::sleep(*delay);
            }
        }
        drop(guest);
        let lines = serial::lines(&read(serial_log)?);
        match serial::first_failure(&lines) {
            Some(failure) => Err(format!("the guest reported {failure:?}")),
            None => serial::check_warnings(&lines, &[]),
        }
    }

    fn start(&self, guest_test: Option<&str>, serial_log: &Path) -> Result<Guest, String> {
        let mut extra_arguments = Vec::new();
        if let Some(rig) = &self.rig {
            extra_arguments = rig.arguments()?;
        }
        if self.case.counts_instructions {
            extra_arguments.extend(COUNT_INSTRUCTIONS.map(str::to_owned));
        }
        let serial_socket = SocketPath::new();
        let command = qemu::headless_command(&Setup {
            firmware: self.firmware,
            image: &self.files.disk,
            image_interface: self.case.image_interface,
            serial_log,
            serial_socket: serial_socket.path(),
            machine: self.case.machine,
            cpu: self.case.cpu,
            memory: self.case.memory,
            guest_test,
            extra_arguments: &extra_arguments,
        })?;
        let machine = Machine::start(command, create(&self.files.qemu_log)?)?;
        Ok(Guest::new(machine, serial_log, serial_socket, self.time_limit))
    }

    /// Boots the machine, waits until the guest is done and captures the screen. QEMU has ended when
    /// this returns, whatever the result.
    fn capture(&mut self) -> Result<Evidence, String> {
        let case = self.case;
        let mut guest = self.start(case.guest_test, &self.files.serial)?;
        if let Some(rig) = &mut self.rig {
            rig.exercise(&mut guest)?;
        }
        match case.nmi_after {
            Some(NmiMoment::Line(line)) => {
                guest.wait_for_line(line)?;
                guest.qmp()?.inject_nmi()?;
            }
            Some(NmiMoment::LineInUserMode(line)) => {
                guest.wait_for_line(line)?;
                inject_nmi_in_user_mode(&mut guest)?;
            }
            None => {}
        }
        guest.wait(|lines| progress(lines, &case.expectation))?;
        if let Expectation::Fault(_) = case.expectation {
            guest.qmp()?.inject_nmi()?;
            thread::sleep(NMI_GRACE);
        }
        let mut screen = Vec::new();
        if case.has_screen {
            guest.qmp()?.screendump(&self.files.screen)?;
            let image = ppm::parse(&read(&self.files.screen)?)?;
            screen = screen::decode(&image, font::glyph);
        }
        drop(guest);
        let serial = serial::lines(&read(&self.files.serial)?);
        Ok(Evidence { serial, screen })
    }
}

/// Stops the guest to see where it is, so that it can't enter the kernel before the NMI arrives.
fn inject_nmi_in_user_mode(guest: &mut Guest) -> Result<(), String> {
    let qmp = guest.qmp()?;
    for _ in 0..USER_MODE_TRIES {
        qmp.stop()?;
        let is_in_user_mode = qmp.is_in_user_mode()?;
        if is_in_user_mode {
            qmp.inject_nmi()?;
        }
        qmp.resume()?;
        if is_in_user_mode {
            return Ok(());
        }
        thread::sleep(USER_MODE_PAUSE);
    }
    Err("the guest never ran in user mode".to_owned())
}

fn judge(case: &TestCase, evidence: &Evidence) -> Result<(), String> {
    if let Some(required) = case.required_line
        && !evidence.serial.iter().any(|line| line == required)
    {
        return Err(format!("no serial line is {required:?}"));
    }
    serial::check_warnings(&evidence.serial, case.warnings)?;
    match &case.expectation {
        Expectation::Completion { check, .. } => match serial::first_failure(&evidence.serial) {
            Some(failure) => Err(format!("the guest reported {failure:?}")),
            None => check(evidence),
        },
        Expectation::Fault(expected) => fault::check(expected, evidence),
        Expectation::Error { line, check } => {
            check_error(line, &evidence.serial).and_then(|()| check(evidence))
        }
    }
}

fn check_error(expected: &str, serial: &[String]) -> Result<(), String> {
    let first = serial::first_failure(serial);
    let last = serial.iter().rfind(|line| !line.is_empty()).map(String::as_str);
    if first == Some(expected) && last == Some(expected) {
        Ok(())
    } else {
        Err(format!("the first failure is {first:?} and the last line {last:?}, not {expected:?}"))
    }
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
            Some(_) if has_line(fault::LAST_LINE) || has_line(fault::NESTED_LAST_LINE) => {
                Progress::Done
            }
            Some(_) => Progress::Reporting,
            None => match lines.iter().find(|line| line.starts_with(fault::TEST_PASSED_PREFIX)) {
                Some(line) => Progress::Failed(line.clone()),
                None => Progress::Running,
            },
        },
        Expectation::Error { line, .. } => match failure {
            Some(failure) if failure != *line => Progress::Failed(failure.to_owned()),
            Some(_) => Progress::Done,
            None => Progress::Running,
        },
    }
}

/// The log of an earlier boot in the directory of a case. The first one has the number 1.
pub fn earlier_serial_file(number: usize) -> String {
    format!("serial-{number}.log")
}

struct CaseFiles {
    directory: PathBuf,
    disk: PathBuf,
    earlier_serials: Vec<PathBuf>,
    serial: PathBuf,
    screen: PathBuf,
    qemu_log: PathBuf,
}

impl CaseFiles {
    /// Copies the image into `directory` and clears what an earlier run left there.
    fn prepare(directory: &Path, image: &Path, earlier_boots: usize) -> Result<Self, String> {
        let directory = path::absolute(directory)
            .map_err(|error| format!("cannot resolve {}: {error}", directory.display()))?;
        fs::create_dir_all(&directory)
            .map_err(|error| format!("cannot create {}: {error}", directory.display()))?;
        let files = Self {
            disk: directory.join(DISK_FILE),
            earlier_serials: (1..=earlier_boots)
                .map(|number| directory.join(earlier_serial_file(number)))
                .collect(),
            serial: directory.join(SERIAL_FILE),
            screen: directory.join("screen.ppm"),
            qemu_log: directory.join("qemu.log"),
            directory,
        };
        remove_if_present(&files.screen)?;
        for log in files.earlier_serials.iter().chain([&files.serial]) {
            create(log)?;
        }
        fs::copy(image, &files.disk)
            .map_err(|error| format!("cannot copy {}: {error}", image.display()))?;
        Ok(files)
    }

    fn describe_logs(&self) -> String {
        let describe_log = |title: &str, path| match read(path) {
            Ok(raw) => describe(title, &serial::lines(&raw)),
            Err(error) => error,
        };
        let mut logs: Vec<String> = (1..)
            .zip(&self.earlier_serials)
            .map(|(number, path)| describe_log(&format!("serial log of boot {number}"), path))
            .collect();
        logs.push(describe_log("serial log", &self.serial));
        logs.push(describe_log("QEMU messages", &self.qemu_log));
        logs.join("\n")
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
    use super::*;

    const COMPLETION: Expectation =
        Expectation::Completion { line: "[info] boot complete", check: |_| Ok(()) };
    const FAULT: Expectation =
        Expectation::Fault(ExpectedFault::Panic { message: "out of patience" });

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
    fn an_error_case_needs_that_error_first_and_last() {
        const EXPECTED: &str = "[error] no timer";
        let expectation = Expectation::Error { line: EXPECTED, check: |_| Ok(()) };
        let after = |log: &str| {
            let lines = serial::lines(log.as_bytes());
            (progress(&lines, &expectation), check_error(EXPECTED, &lines).is_ok())
        };
        assert_eq!(after("[info] kernel\n"), (Progress::Running, false));
        assert_eq!(after("[info] kernel\n[error] no timer\n\n"), (Progress::Done, true));
        assert_eq!(after("[error] no timer\n[info] boot complete\n"), (Progress::Done, false));
        let other = Progress::Failed("[error] disk".to_owned());
        assert_eq!(after("[error] disk\n[error] no timer\n"), (other, false));
    }

    #[test]
    fn every_case_runs_once_and_failures_are_counted() {
        const fn case(name: &'static str) -> TestCase {
            TestCase {
                name,
                guest_test: None,
                machine: "",
                cpu: "",
                memory: "",
                image_interface: "",
                rig: None,
                earlier_boots: &[],
                startup: Startup::Shell,
                time_limit: Duration::ZERO,
                is_timed: false,
                has_screen: true,
                counts_instructions: false,
                nmi_after: None,
                required_line: None,
                warnings: &[],
                expectation: COMPLETION,
            }
        }
        const CASES: [TestCase; 5] = [case("a"), case("b"), case("c"), case("d"), case("e")];
        for worker_count in [1, 3, 8] {
            let names = std::sync::Mutex::new(Vec::new());
            let failures = count_failures(&CASES.each_ref(), worker_count, |case: &TestCase| {
                names.lock().unwrap().push(case.name);
                !["b", "e"].contains(&case.name)
            });
            let mut names = names.into_inner().unwrap();
            names.sort_unstable();
            assert_eq!((names, failures), (vec!["a", "b", "c", "d", "e"], 2));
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
