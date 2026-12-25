//! Builds QEMU command lines and owns running QEMU processes.

use std::env;
use std::ffi::OsString;
use std::fs::File;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};

use crate::{qmp, supervisor};

const QEMU: &str = "qemu-system-x86_64";
const FIRMWARE_VARIABLE: &str = "MARROW_FIRMWARE";
const FIRMWARE_IN_PREFIX: &str = "share/qemu/edk2-x86_64-code.fd";
pub const DEFAULT_MACHINE: &str = "q35";
pub const DEFAULT_IMAGE_INTERFACE: &str = "ide";
pub const DEFAULT_CPU: &str = "max";
const MACHINE_ARGUMENTS: [&str; 3] = ["-no-reboot", "-net", "none"];
const INTERACTIVE_MEMORY: &str = "512M";
/// The name is mirrored in `kernel/src/guest_tests/runner.rs`.
const TEST_NAME_ITEM: &str = "opt/org.marrowos/test";

/// A supervised QEMU process that has ended once this is dropped. Fields are dropped in the order
/// written here: closing the QMP connection makes the supervisor stop QEMU, then `process` waits.
pub struct Machine {
    pub qmp: qmp::Client<ChildStdin>,
    process: Process,
}

struct Process(Child);

impl Machine {
    /// Starts `command` with QMP on its standard input and output. It must end when its standard
    /// input is closed.
    pub fn start(mut command: Command, error_log: File) -> Result<Self, String> {
        let program = command.get_program().to_owned();
        let mut process = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(error_log)
            .spawn()
            .map_err(|error| format!("cannot start {}: {error}", program.display()))?;
        let commands = process.stdin.take().expect("stdin was requested as a pipe");
        let replies = process.stdout.take().expect("stdout was requested as a pipe");
        Ok(Self { qmp: qmp::Client::new(commands, replies), process: Process(process) })
    }

    /// Returns the exit status if the process has ended by itself.
    pub fn exit_status(&mut self) -> Result<Option<ExitStatus>, String> {
        self.process.0.try_wait().map_err(|error| format!("cannot query QEMU: {error}"))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if let Err(error) = self.0.wait() {
            eprintln!("cannot wait for the QEMU supervisor {}: {error}", self.0.id());
        }
    }
}

/// Boots `image` in a window until the user closes it. Disk writes are discarded, which keeps the
/// image fit for writing to a USB stick.
///
/// QEMU replaces this process, so it gets the terminal and every signal meant for `xtask`. This
/// returns only if QEMU can't be started.
pub fn run_interactive(image: &Path) -> Result<(), String> {
    let mut command = base_command(
        &firmware()?,
        &format!("if={DEFAULT_IMAGE_INTERFACE},file={},snapshot=on", option_value(image)?),
        DEFAULT_MACHINE,
        DEFAULT_CPU,
        INTERACTIVE_MEMORY,
    )?;
    command.args(["-serial", "stdio"]);
    Err(format!("cannot start {QEMU}: {}", command.exec()))
}

/// What differs between headless machines.
pub struct Setup<'a> {
    pub firmware: &'a Path,
    pub image: &'a Path,
    /// As QEMU's `-drive if=` takes it.
    pub image_interface: &'a str,
    pub serial_log: &'a Path,
    /// As QEMU's `-machine` takes it.
    pub machine: &'a str,
    /// As QEMU's `-cpu` takes it.
    pub cpu: &'a str,
    /// A size as QEMU's `-m` takes it.
    pub memory: &'a str,
    /// Read by a kernel that contains the guest tests.
    pub guest_test: Option<&'a str>,
    pub extra_arguments: &'a [String],
}

/// A supervised machine without a window that writes its serial port to a file and speaks QMP on
/// stdio.
pub fn headless_command(setup: &Setup) -> Result<Command, String> {
    supervisor::wrap(&headless_qemu(setup)?)
}

fn headless_qemu(setup: &Setup) -> Result<Command, String> {
    let drive = format!("if={},file={}", setup.image_interface, option_value(setup.image)?);
    let mut command = base_command(setup.firmware, &drive, setup.machine, setup.cpu, setup.memory)?;
    command.args(["-display", "none"]);
    command.args(["-chardev", &format!("file,id=serial,path={}", option_value(setup.serial_log)?)]);
    command.args(["-serial", "chardev:serial"]);
    command.args(["-qmp", "stdio"]);
    // The supervisor can't stop QEMU if both `xtask` processes are killed at once.
    command.args(["-run-with", "exit-with-parent=on"]);
    if let Some(name) = setup.guest_test {
        command.args(["-fw_cfg", &format!("name={TEST_NAME_ITEM},string={name}")]);
    }
    command.args(setup.extra_arguments);
    Ok(command)
}

fn base_command(
    firmware: &Path,
    drive: &str,
    machine: &str,
    cpu: &str,
    memory: &str,
) -> Result<Command, String> {
    let firmware = option_value(firmware)?;
    let mut command = Command::new(QEMU);
    command.args(["-machine", machine]);
    command.args(["-cpu", cpu]);
    command.args(MACHINE_ARGUMENTS);
    command.args(["-m", memory]);
    command.args(["-drive", &format!("if=pflash,format=raw,readonly=on,file={firmware}")]);
    command.args(["-drive", &format!("format=raw,{drive}")]);
    Ok(command)
}

/// QEMU splits option lists at commas and reads a doubled comma as a literal one.
pub fn option_value(path: &Path) -> Result<String, String> {
    let path = path.to_str().ok_or_else(|| format!("{} is not UTF-8", path.display()))?;
    Ok(path.replace(',', ",,"))
}

pub fn firmware() -> Result<PathBuf, String> {
    let path = match env::var_os(FIRMWARE_VARIABLE) {
        Some(path) => PathBuf::from(path),
        None => homebrew_prefix()?.join(FIRMWARE_IN_PREFIX),
    };
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!(
            "no UEFI firmware at {}. Install QEMU or set {FIRMWARE_VARIABLE}",
            path.display()
        ))
    }
}

fn homebrew_prefix() -> Result<PathBuf, String> {
    let output = Command::new("brew").args(["--prefix", "qemu"]).output().map_err(|error| {
        format!("cannot run brew to find the firmware: {error}. Set {FIRMWARE_VARIABLE}")
    })?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        return Err(format!("brew --prefix qemu failed: {}", message.trim()));
    }
    let prefix = String::from_utf8(output.stdout)
        .map_err(|_| "brew --prefix qemu printed a path that is not UTF-8".to_owned())?;
    Ok(PathBuf::from(OsString::from(prefix.trim_end())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(memory: &str, guest_test: Option<&str>) -> Vec<String> {
        let setup = Setup {
            firmware: Path::new("/fw/a,b.fd"),
            image: Path::new("/my disk,1.img"),
            image_interface: "virtio",
            serial_log: Path::new("/logs/x,y/serial.log"),
            machine: "q35,acpi=off",
            cpu: "max,smap=off",
            memory,
            guest_test,
            extra_arguments: &["-device".to_owned(), "edu".to_owned()],
        };
        let command = headless_qemu(&setup).unwrap();
        command.get_args().map(|argument| argument.to_str().unwrap().to_owned()).collect()
    }

    #[test]
    fn machine_memory_and_guest_test_reach_the_command_line() {
        let released = arguments("6G", None);
        assert!(released.windows(2).any(|pair| pair == ["-m", "6G"]));
        assert!(released.windows(2).any(|pair| pair == ["-machine", "q35,acpi=off"]));
        assert!(released.windows(2).any(|pair| pair == ["-cpu", "max,smap=off"]));
        assert!(!released.iter().any(|argument| argument == "-fw_cfg"));
        let guest_test = arguments("512M", Some("nmi"));
        let expected = ["-fw_cfg", "name=opt/org.marrowos/test,string=nmi"];
        assert!(guest_test.windows(2).any(|pair| pair == expected));
        assert!(guest_test.ends_with(&["-device".to_owned(), "edu".to_owned()]));
    }

    #[test]
    fn commas_in_paths_are_doubled_and_spaces_kept() {
        let arguments = arguments("512M", None);
        let contains = |expected: &str| arguments.iter().any(|argument| argument == expected);
        assert!(contains("if=pflash,format=raw,readonly=on,file=/fw/a,,b.fd"));
        assert!(contains("format=raw,if=virtio,file=/my disk,,1.img"));
        assert!(contains("file,id=serial,path=/logs/x,,y/serial.log"));
        assert!(arguments.windows(2).any(|pair| pair == ["-display", "none"]));
    }
}
