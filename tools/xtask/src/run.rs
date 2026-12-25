//! The machine that a person uses.

use std::os::unix::process::CommandExt;
use std::path::Path;

use crate::qemu::{
    DEFAULT_CPU, DEFAULT_IMAGE_INTERFACE, DEFAULT_MACHINE, QEMU, base_command, firmware,
    option_value,
};

const INTERACTIVE_MEMORY: &str = "512M";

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
