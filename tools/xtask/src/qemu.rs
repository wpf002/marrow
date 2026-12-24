//! Builds QEMU command lines and owns running QEMU processes.

use std::env;
use std::ffi::OsString;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};

use crate::qmp;

const QEMU: &str = "qemu-system-x86_64";
const FIRMWARE_VARIABLE: &str = "MARROW_FIRMWARE";
const FIRMWARE_IN_PREFIX: &str = "share/qemu/edk2-x86_64-code.fd";
const MACHINE_ARGUMENTS: [&str; 9] =
    ["-machine", "q35", "-cpu", "max", "-m", "512M", "-no-reboot", "-net", "none"];

/// A QEMU process that is killed and reaped when dropped.
pub struct Machine {
    process: Child,
    pub qmp: qmp::Client<ChildStdin>,
}

impl Machine {
    /// Starts `command` with QMP on its standard input and output.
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
        Ok(Self { process, qmp: qmp::Client::new(commands, replies) })
    }

    /// Returns the exit status if the process has ended by itself.
    pub fn exit_status(&mut self) -> Result<Option<ExitStatus>, String> {
        self.process.try_wait().map_err(|error| format!("cannot query QEMU: {error}"))
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        if let Err(error) = self.process.kill().and_then(|()| self.process.wait()) {
            eprintln!("cannot stop QEMU process {}: {error}", self.process.id());
        }
    }
}

/// Boots `image` in a window until the user closes it. Disk writes are discarded, which keeps the
/// image fit for writing to a USB stick.
pub fn run_interactive(image: &Path) -> Result<(), String> {
    let mut command = base_command(&firmware()?, image, ",snapshot=on")?;
    command.args(["-serial", "stdio"]);
    let status = command.status().map_err(|error| format!("cannot start {QEMU}: {error}"))?;
    if status.success() { Ok(()) } else { Err(format!("QEMU ended with {status}")) }
}

/// A windowless machine that writes its serial port to `serial_log` and speaks QMP on stdio.
pub fn headless_command(
    firmware: &Path,
    image: &Path,
    serial_log: &Path,
) -> Result<Command, String> {
    let mut command = base_command(firmware, image, "")?;
    command.args(["-display", "none"]);
    command.args(["-chardev", &format!("file,id=serial,path={}", option_value(serial_log)?)]);
    command.args(["-serial", "chardev:serial"]);
    command.args(["-qmp", "stdio"]);
    Ok(command)
}

fn base_command(firmware: &Path, image: &Path, image_options: &str) -> Result<Command, String> {
    let firmware = option_value(firmware)?;
    let image = option_value(image)?;
    let mut command = Command::new(QEMU);
    command.args(MACHINE_ARGUMENTS);
    command.args(["-drive", &format!("if=pflash,format=raw,readonly=on,file={firmware}")]);
    command.args(["-drive", &format!("format=raw,file={image}{image_options}")]);
    Ok(command)
}

/// QEMU splits option lists at commas and reads a doubled comma as a literal one.
fn option_value(path: &Path) -> Result<String, String> {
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

    #[test]
    fn commas_in_paths_are_doubled_and_spaces_kept() {
        let command = headless_command(
            Path::new("/fw/a,b.fd"),
            Path::new("/my disk,1.img"),
            Path::new("/logs/x,y/serial.log"),
        )
        .unwrap();
        let arguments: Vec<&str> =
            command.get_args().map(|argument| argument.to_str().unwrap()).collect();
        assert!(arguments.contains(&"if=pflash,format=raw,readonly=on,file=/fw/a,,b.fd"));
        assert!(arguments.contains(&"format=raw,file=/my disk,,1.img"));
        assert!(arguments.contains(&"file,id=serial,path=/logs/x,,y/serial.log"));
        assert!(arguments.windows(2).any(|pair| pair == ["-display", "none"]));
    }
}
