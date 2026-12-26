//! Pipes that fill up, end early or carry a lot.

use std::path::Path;
use std::thread;
use std::time::Duration;

use super::super::files::RootDisk;
use super::super::files::root_disk::{Root, add_file, check_file};
use super::CONTROL_C;
use crate::guest::Guest;
use crate::guest::session::Session;
use crate::harness::DISK_FILE;
use crate::rig::Rig;

const DATA_BYTES: usize = 1_000_000;
/// A line that doesn't fit into the memory of a program.
const LONG_LINE_BYTES: usize = 5_000_000;
const SAMPLES: usize = 30;
const SAMPLE_INTERVAL: Duration = Duration::from_millis(40);
/// Time for a pipeline to start, and to fill its pipe.
const START_TIME: Duration = Duration::from_millis(700);
/// How many percent of the samples may find an idle processor busy, or a busy one idle.
const TOLERANCE_PERCENT: usize = 25;

pub fn build(directory: &Path) -> Result<Box<dyn Rig>, String> {
    let image = directory.join(DISK_FILE);
    add_file(&image, "/data", &data())?;
    add_file(&image, "/long", &[b'a'; LONG_LINE_BYTES])?;
    Ok(Box::new(RootDisk { exercise, ..RootDisk::new(directory, check_copies) }))
}

/// Bytes without a short period, so that a lost or repeated part shows.
fn data() -> Vec<u8> {
    let mut state = 1_u32;
    let next = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 24) as u8
    };
    std::iter::repeat_with(next).take(DATA_BYTES).collect()
}

fn check_copies(root: &mut Root, _directory: &Path) -> Result<(), String> {
    check_file(root, "/copy", &data())
}

fn exercise(guest: &mut Guest) -> Result<(), String> {
    let mut session = Session::start(guest)?;
    session.play(guest, include_str!("pipes.txt"))?;

    // This also shows that the samples can tell a busy processor from an idle one.
    start(guest, &mut session, "yes | wc")?;
    let busy = idle_samples(guest)?;
    session.send(CONTROL_C)?;
    session.expect(guest, "^C\n/$ ")?;
    start(guest, &mut session, "yes | sleep 3")?;
    let full = idle_samples(guest)?;
    session.expect(guest, "/$ ")?;

    let tolerated = SAMPLES * TOLERANCE_PERCENT / 100;
    if busy > tolerated {
        return Err(format!("the processor was idle in {busy} of {SAMPLES} samples beside yes"));
    }
    if full < SAMPLES - tolerated {
        return Err(format!("with a full pipe, only {full} of {SAMPLES} samples were idle"));
    }
    Ok(())
}

fn start(guest: &mut Guest, session: &mut Session, command: &str) -> Result<(), String> {
    session.send(format!("{command}\r").as_bytes())?;
    session.expect(guest, &format!("{command}\n"))?;
    thread::sleep(START_TIME);
    Ok(())
}

/// How often the processor of the guest is halted.
fn idle_samples(guest: &mut Guest) -> Result<usize, String> {
    const REGISTERS: &str = "{\"execute\":\"human-monitor-command\",\
                             \"arguments\":{\"command-line\":\"info registers\"}}";
    let mut idle = 0;
    for _ in 0..SAMPLES {
        thread::sleep(SAMPLE_INTERVAL);
        let answer = guest.qmp()?.execute(REGISTERS)?;
        let registers = answer.as_str().ok_or("QEMU didn't show the registers")?;
        idle += usize::from(registers.contains("HLT=1"));
    }
    Ok(idle)
}
