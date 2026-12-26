//! Tests of the root filesystem through the system calls. The programs check what they read, and
//! the host looks into the image afterwards.

mod failing_disk;

use super::user::{Resources, ends_with, run, run_together};
use crate::drivers::block::BlockDevice;
use crate::drivers::disk::queue::TEST_TIME_LIMIT_MILLISECONDS;
use crate::drivers::registry::block_devices;
use crate::fs::path::Path;
use crate::process::table::{Parent, Relations};
use crate::process::{self, Setup, SpawnError};
use crate::{error, fs, info, task};
use abi::{Error, ExitStatus, FIRST_USER, SYSTEM_USER};
use alloc::sync::Arc;
use core::sync::atomic::Ordering;
use core::time::Duration;
use failing_disk::{Behaviour, FailingDisk};
use usertests::files::{argument, holder, rounds};
use usertests::{fuzz, registers, spinner};

const SUCCESS: ExitStatus = ExitStatus::Exited(0);

fn mount(disks: &[Arc<dyn BlockDevice>]) -> bool {
    fs::mount_root(disks);
    if !fs::has_root() {
        error!("files: there is no root filesystem");
    }
    fs::has_root()
}

/// Compares the whole volume with the rules of its format.
fn volume_is_consistent() -> bool {
    let summary = fs::with_root(|root| {
        root.volume().check().map_err(|error| {
            error!("files: the check of the volume found: {error}");
            Error::Corrupted
        })
    });
    match summary {
        Ok(summary) => {
            info!(
                "files: {} files and {} directories are consistent",
                summary.files, summary.directories
            );
            true
        }
        Err(_) => false,
    }
}

/// Runs `test` between a mount and two checks of the volume.
pub fn on_root(test: impl FnOnce() -> bool) -> bool {
    mount(&block_devices()) && volume_is_consistent() && test() && volume_is_consistent()
}

pub fn write() -> bool {
    on_root(|| run("file-work", argument::WRITE, SUCCESS))
}

pub fn check() -> bool {
    on_root(|| run("file-work", argument::CHECK, SUCCESS))
}

/// The host has put a volume of the first version in the place of the root.
pub fn first_version() -> bool {
    on_root(|| run("file-work", argument::FIRST_VERSION, SUCCESS))
}

/// Goes on until the host cuts the power.
pub fn write_rounds() -> bool {
    on_root(|| run("rounds", rounds::RUN, SUCCESS))
}

pub fn check_rounds() -> bool {
    on_root(|| run("rounds", rounds::CHECK, SUCCESS))
}

pub fn calls() -> bool {
    on_root(|| run("file-calls", 0, SUCCESS))
}

pub fn fill() -> bool {
    on_root(|| run("file-work", argument::FILL, SUCCESS))
}

/// The host stops the disk from answering for a while.
pub fn silence() -> bool {
    /// Two of these are longer than the pause between regular commits.
    const TIME_LIMIT_MILLISECONDS: u64 = 3500;
    on_root(|| {
        TEST_TIME_LIMIT_MILLISECONDS.store(TIME_LIMIT_MILLISECONDS, Ordering::Relaxed);
        run("file-work", argument::SYNC_SILENT_DISK, SUCCESS)
    })
}

/// The host has damaged a directory and an inode.
pub fn damage() -> bool {
    mount(&block_devices()) && run("file-work", argument::READ_DAMAGED, SUCCESS)
}

/// Two programs that use files, one that computes and one that watches its registers.
pub fn load() -> bool {
    const ROUNDS: u64 = 80_000_000;
    on_root(|| {
        run_together(&[
            ("file-work", argument::WORK | 1, SUCCESS),
            ("file-work", argument::WORK | 2, SUCCESS),
            ("spinner", ROUNDS, ExitStatus::Exited(spinner::EXIT_CODE)),
            ("registers", registers::ALONE | 9, SUCCESS),
        ])
    })
}

pub fn random_calls() -> bool {
    let end = ExitStatus::Exited(fuzz::EXIT_CODE);
    on_root(|| {
        let Some(before) = Resources::after_peak() else { return false };
        run_together(&[("fuzz", 0x1001, end), ("fuzz", 0x1002, end), ("fuzz", 0x1003, end)])
            && before.come_back("random calls with files")
    })
}

/// The same calls by programs of an ordinary user, who owns only the directory for them.
pub fn random_calls_of_a_user() -> bool {
    const SEEDS: [u64; 3] = [0x2001, 0x2002, 0x2003];
    on_root(|| {
        if let Err(error) = give_directory(b"/fuzz", FIRST_USER) {
            error!("files: can't make the directory for the user: {error:?}");
            return false;
        }
        let Some(before) = Resources::after_peak() else { return false };
        let relations = Relations { user: Some(FIRST_USER), ..Relations::child_of(Parent::Kernel) };
        let children = SEEDS.map(|seed| {
            process::spawn_embedded(
                "fuzz",
                &Setup { relations, ..Setup::simple(Parent::Kernel, seed) },
            )
        });
        let mut all_hold = true;
        for child in children {
            all_hold &= match child {
                Ok(child) => ends_with(child, ExitStatus::Exited(fuzz::EXIT_CODE)),
                Err(error) => {
                    error!("files: the program of a user didn't start: {error}");
                    false
                }
            };
        }
        all_hold && before.come_back("random calls of a user")
    })
}

fn give_directory(path: &[u8], user: u32) -> Result<(), Error> {
    let path = Path::parse(path)?;
    fs::with_root(|root| {
        root.make_directory(SYSTEM_USER, path)?;
        root.set_access(SYSTEM_USER, path, Some(user), None)?;
        root.sync()
    })
}

pub fn leaks() -> bool {
    on_root(|| {
        let Some(before) = Resources::after_peak() else { return false };
        run("holder", holder::PARENT, SUCCESS) && before.come_back("open files")
    })
}

fn spawn_hello() -> Result<process::ProcessId, SpawnError> {
    let path = Path::parse(b"/bin/hello").map_err(SpawnError::File)?;
    process::spawn_file(path, &Setup::simple(Parent::Kernel, 0))
}

/// Every error of the disk must reach the program that syncs, and the changes must be safe once a
/// later sync works.
pub fn errors() -> bool {
    /// Enough for the regular commit to fail as well.
    const LONGER_THAN_COMMIT_INTERVAL: Duration = Duration::from_secs(7);
    let Some(disk) = failing_root(Behaviour::Works) else { return false };
    disk.set(Behaviour::ReadsFail);
    let unread = spawn_hello();
    if !matches!(unread, Err(SpawnError::File(Error::DiskFailed))) {
        error!("files-errors: a program from a failing disk gave {unread:?}");
        return false;
    }
    disk.set(Behaviour::Works);
    let hello = spawn_hello().map(process::wait);
    if !matches!(hello, Ok(Some(SUCCESS))) {
        error!("files-errors: the disk works again, but the program gave {hello:?}");
        return false;
    }
    let cases = [
        (Behaviour::WritesFail, Error::DiskFailed),
        (Behaviour::FlushesFail, Error::DiskFailed),
        (Behaviour::LosesWrites, Error::WritesLost),
    ];
    for (behaviour, error) in cases {
        disk.set(behaviour);
        let number = (error as i64).unsigned_abs();
        if !run("file-work", argument::FAILING_SYNC | number, SUCCESS) {
            error!("files-errors: with {behaviour:?}");
            return false;
        }
        if behaviour == Behaviour::WritesFail {
            task::sleep(LONGER_THAN_COMMIT_INTERVAL);
        }
        disk.set(Behaviour::Works);
        if !run("file-work", argument::SYNC, SUCCESS) {
            error!("files-errors: after {behaviour:?}");
            return false;
        }
    }
    volume_is_consistent()
}

/// A disk that can't be flushed can't be written to safely.
pub fn read_only() -> bool {
    failing_root(Behaviour::FlushesFail).is_some()
        && run("file-work", argument::READ_ONLY, SUCCESS)
        && matches!(spawn_hello().map(process::wait), Ok(Some(SUCCESS)))
}

/// Mounts the root through a disk that can fail.
fn failing_root(behaviour: Behaviour) -> Option<Arc<FailingDisk>> {
    let first = block_devices().into_iter().next();
    let disk = FailingDisk::new(first?, behaviour);
    let root: Arc<dyn BlockDevice> = disk.clone();
    mount(&[root]).then_some(disk)
}
