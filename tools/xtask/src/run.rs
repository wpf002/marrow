//! The machine that a person uses.

mod disk;

use std::os::unix::process::CommandExt;
use std::path::Path;

use crate::args::Forward;
use crate::qemu::{
    DEFAULT_CPU, DEFAULT_IMAGE_INTERFACE, DEFAULT_MACHINE, QEMU, base_command, firmware,
    option_value,
};
use disk::DiskLock;

const INTERACTIVE_MEMORY: &str = "512M";

/// Boots `disk` in a window until the user closes it, after putting the system of `image` on it.
/// What the system writes stays there.
///
/// QEMU replaces this process, so it gets the terminal and every signal meant for `xtask`. What is
/// typed in the terminal goes to the serial port of the guest. This
/// returns only if QEMU can't be started.
pub fn run_interactive(image: &Path, disk: &Path, forwards: &[Forward]) -> Result<(), String> {
    let lock = DiskLock::take(disk)?;
    disk::prepare(image, disk)?;
    lock.keep()?;
    let mut command = base_command(
        &firmware()?,
        &format!("if={DEFAULT_IMAGE_INTERFACE},file={}", option_value(disk)?),
        DEFAULT_MACHINE,
        DEFAULT_CPU,
        INTERACTIVE_MEMORY,
    )?;
    // Without this, Ctrl+C would end QEMU. Now it arrives in the guest like every other key.
    command.args(["-chardev", "stdio,id=serial,signal=off", "-serial", "chardev:serial"]);
    command.args(["-netdev", &user_network(forwards), "-device", "virtio-net-pci,netdev=net"]);
    println!("This terminal is the serial port of the system. Close its window to stop it.");
    Err(format!("cannot start {QEMU}: {}", command.exec()))
}

/// The network that QEMU makes itself. The guest reaches the host at 10.0.2.2.
fn user_network(forwards: &[Forward]) -> String {
    let mut netdev = "user,id=net".to_owned();
    for Forward { host, guest } in forwards {
        netdev += &format!(",hostfwd=tcp:127.0.0.1:{host}-:{guest}");
    }
    netdev
}
