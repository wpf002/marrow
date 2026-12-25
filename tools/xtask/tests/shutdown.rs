//! Kills the real `xtask` while a stand-in for QEMU runs, which must not survive it.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Records its own process id and its parent's, then ignores its input like a hung QEMU. `xtask`
/// starts several at once, so each writes a file of its own before it replaces the record.
const STAND_IN: &str = "#!/bin/sh
trap '' TERM INT HUP
echo \"$$ $PPID\" > \"$STAND_IN_RECORD.$$\"
mv \"$STAND_IN_RECORD.$$\" \"$STAND_IN_RECORD\"
exec sleep 300
";
const STEP_TIME_LIMIT: Duration = Duration::from_secs(20);
const POLL_INTERVAL: Duration = Duration::from_millis(20);

struct Running {
    xtask: Child,
    stand_in: u32,
    parent: u32,
}

/// Starts `xtask` and waits until the stand-in runs.
fn start(name: &str, arguments: &[&str]) -> Running {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("shutdown-{name}"));
    if directory.exists() {
        fs::remove_dir_all(&directory).unwrap();
    }
    fs::create_dir_all(&directory).unwrap();
    let program = directory.join("qemu-system-x86_64");
    fs::write(&program, STAND_IN).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    for file in ["disk.img", "firmware.fd"] {
        fs::write(directory.join(file), "stand-in").unwrap();
    }
    let record = directory.join("record");
    let search_path = std::env::var("PATH").unwrap();
    let xtask = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(arguments)
        .current_dir(&directory)
        .env("PATH", format!("{}:{search_path}", directory.display()))
        .env("MARROW_FIRMWARE", directory.join("firmware.fd"))
        .env("STAND_IN_RECORD", &record)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let (stand_in, parent) = read_record(&record);
    Running { xtask, stand_in, parent }
}

fn read_record(record: &PathBuf) -> (u32, u32) {
    wait_until("the stand-in to start", || record.exists());
    let text = fs::read_to_string(record).unwrap();
    let (process, parent) = text.trim().split_once(' ').unwrap();
    (process.parse().unwrap(), parent.parse().unwrap())
}

fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + STEP_TIME_LIMIT;
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(POLL_INTERVAL);
    }
}

fn is_running(process: u32) -> bool {
    let output = Command::new("ps").args(["-p", &process.to_string()]).output().unwrap();
    output.status.success()
}

fn send_signal(signal: &str, process: u32) {
    let status = Command::new("kill").args([signal, &process.to_string()]).status().unwrap();
    assert!(status.success());
}

const TEST: [&str; 5] = ["test", "--image", "disk.img", "--guest-test-image", "disk.img"];

fn assert_test_leaves_nothing_behind(name: &str, signal: &str) {
    let mut running = start(name, &TEST);
    assert!(is_running(running.stand_in));
    assert_ne!(running.parent, running.xtask.id(), "the stand-in has no supervisor");
    send_signal(signal, running.xtask.id());
    running.xtask.wait().unwrap();
    wait_until("the stand-in to end", || !is_running(running.stand_in));
    wait_until("the supervisor to end", || !is_running(running.parent));
}

#[test]
fn sigkill_during_a_test_stops_qemu_and_the_supervisor() {
    assert_test_leaves_nothing_behind("test-kill", "-KILL");
}

#[test]
fn sigterm_during_a_test_stops_qemu_and_the_supervisor() {
    assert_test_leaves_nothing_behind("test-term", "-TERM");
}

#[test]
fn an_interactive_run_turns_into_qemu() {
    let mut running = start("run", &["run", "--image", "disk.img", "--disk", "run.img"]);
    assert_eq!(running.stand_in, running.xtask.id());
    send_signal("-KILL", running.xtask.id());
    running.xtask.wait().unwrap();
    assert!(!is_running(running.stand_in));
}
