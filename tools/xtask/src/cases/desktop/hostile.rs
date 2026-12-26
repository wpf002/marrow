//! Programs with windows that misbehave, and more windows than there is room for.

use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use super::super::files::root_disk::{open_checked, read_file, replace_file};
use super::{NAME, PASSWORD, create_first_user, log_in, open};
use crate::desktop::Desktop;
use crate::harness::DISK_FILE;

/// What `programs/desktop/src/bin/hostile-window.rs` can do, and whether its window stays.
const MODES: [(&str, bool); 6] = [
    ("garbage", false),
    ("crash", false),
    ("titles", true),
    ("damage", true),
    ("draw", true),
    ("hang", true),
];
/// For a command in the terminal while another program does its worst. The time includes typing.
const LONGEST_ANSWER: Duration = Duration::from_secs(15);
/// Until the desktop stops waiting for the answer to a request to close.
const CLOSING: Duration = Duration::from_secs(4);
const MOST_WINDOWS: usize = 12;
const ROUNDS: usize = 3;

/// The button for the file browser opens the hostile program instead.
pub fn install(directory: &Path) -> Result<(), String> {
    replace_file(&directory.join(DISK_FILE), "/bin/files", "/bin/hostile-window")
}

pub fn endure(desktop: &mut Desktop) -> Result<(), String> {
    create_first_user(desktop)?;
    open(desktop, "Terminal")?;
    desktop.wait_for("/home/ada$")?;
    desktop.enter("ps | wc -l > before")?;
    for (mode, stays) in MODES {
        desktop.enter(&format!("echo {mode} > mode"))?;
        thread::sleep(Duration::from_secs(1));
        let (x, y) = desktop.wait_for_lowest("Files")?.center();
        desktop.click(x, y)?;
        if stays {
            desktop.wait_for_window("Hostile")?;
        } else {
            desktop.wait_until_gone("Hostile")?;
        }
        check_terminal(desktop, mode).map_err(|error| format!("mode {mode}: {error}"))?;
        if stays {
            close(desktop, mode).map_err(|error| format!("mode {mode}: {error}"))?;
        }
    }
    thread::sleep(Duration::from_secs(1));
    desktop.enter("ps | wc -l > after; sync; echo \"wri\"\"tten\"")?;
    desktop.wait_for("written").map(drop)
}

/// As many processes run as before the first hostile one.
pub fn check_counts(directory: &Path) -> Result<(), String> {
    let mut root = open_checked(&directory.join(DISK_FILE))?;
    let [before, after] =
        [read_file(&mut root, "/home/ada/before")?, read_file(&mut root, "/home/ada/after")?];
    if before.is_empty() || before != after {
        let [before, after] =
            [before, after].map(|count| String::from_utf8_lossy(&count).into_owned());
        return Err(format!("{before:?} processes ran before and {after:?} after"));
    }
    Ok(())
}

/// The pointer still moves windows to the front, and a program still answers.
fn check_terminal(desktop: &mut Desktop, mode: &str) -> Result<(), String> {
    let started = Instant::now();
    let (x, y) = desktop.wait_for_lowest("Terminal")?.center();
    desktop.click(x, y)?;
    desktop.wait_for_window("Terminal")?;
    desktop.enter(&format!("echo \"al\"\"ive-{mode}\""))?;
    desktop.wait_for(&format!("alive-{mode}"))?;
    let took = started.elapsed();
    if took > LONGEST_ANSWER {
        return Err(format!("the terminal took {took:?}"));
    }
    Ok(())
}

fn close(desktop: &mut Desktop, mode: &str) -> Result<(), String> {
    let (x, y) = desktop.wait_for_lowest("Hostile")?.center();
    desktop.click(x, y)?;
    desktop.wait_for_window("Hostile")?;
    desktop.press(&["alt", "f4"])?;
    if mode != "draw" {
        thread::sleep(CLOSING);
        desktop.press(&["alt", "f4"])?;
        desktop.wait_for("Hostile is not responding")?;
        desktop.capture(&format!("end-{mode}"))?;
        desktop.press(&["tab"])?;
        desktop.press(&["ret"])?;
    }
    desktop.wait_until_gone("Hostile")
}

/// Opens as many windows as there can be and leaves them to the end of the session.
pub fn open_many(desktop: &mut Desktop) -> Result<(), String> {
    create_first_user(desktop)?;
    for round in 0..ROUNDS {
        if round > 0 {
            log_in(desktop, NAME, PASSWORD)?;
        }
        let (x, y) = desktop.wait_for_lowest("Files")?.center();
        for _ in 0..MOST_WINDOWS {
            desktop.click(x, y)?;
        }
        desktop.click(x, y)?;
        desktop.wait_for("Can't Open")?;
        desktop.capture("many")?;
        desktop.press(&["ret"])?;
        desktop.wait_until_gone("Can't Open")?;
        desktop.press(&["alt", "f4"])?;
        desktop.click_text("Log Out")?;
        desktop.wait_for("11 windows are open")?;
        desktop.press(&["ret"])?;
        desktop.wait_for("Password")?;
    }
    Ok(())
}
