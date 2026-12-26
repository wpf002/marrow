//! The files of the accounts in `/system`, which only the system can enter.

use crate::request::Failure;
use abi::{Error, FileKind, Mode, OpenFlags, SYSTEM_USER};
use accounts::{Accounts, Failures};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;
use user::files::{self, Directory, File};
use user::process;
use user::system::{clock, process_id, random, sleep};

const DIRECTORY: &str = "/system";
const HOMES: &str = "/home";
const ACCOUNTS: &str = "/system/accounts";
const FAILURES: &str = "/system/failures";
/// Followed by the id of the process that has it or wants it.
const LOCK: &str = "lock-";
const LONGEST_WAIT: Duration = Duration::from_secs(5);
const SHORTEST_PAUSE: Duration = Duration::from_millis(5);
/// Far more than the longest accounts need.
const LONGEST_FILE: u64 = 256 * 1024;

/// Makes the directories that are missing, closes the one of the system to everybody else, and
/// removes the locks of the time before the start. `init` does this before anybody can log in.
pub fn prepare() -> Result<(), Error> {
    for (path, mode) in [(DIRECTORY, Mode::PRIVATE_DIRECTORY), (HOMES, Mode::NEW_DIRECTORY)] {
        match files::make_directory(path) {
            Ok(()) | Err(Error::AlreadyExists) => {}
            Err(error) => return Err(error),
        }
        let status = files::status(path)?;
        if status.kind != FileKind::Directory {
            return Err(Error::NotDirectory);
        }
        if (status.owner, status.mode) != (SYSTEM_USER, mode) {
            files::set_access(path, Some(SYSTEM_USER), Some(mode))?;
        }
    }
    for process in lock_holders()? {
        files::remove(&lock_path(process))?;
    }
    Ok(())
}

fn lock_path(process: u64) -> String {
    format!("{DIRECTORY}/{LOCK}{process}")
}

fn lock_holders() -> Result<Vec<u64>, Error> {
    let directory = Directory::open(DIRECTORY)?;
    let mut holders = Vec::new();
    while let Some(entry) = directory.next_entry()? {
        holders.extend(entry.name().strip_prefix(LOCK).and_then(|id| id.parse::<u64>().ok()));
    }
    Ok(holders)
}

/// While it exists, no other process changes the files.
///
/// Everybody who wants to change them makes a file with a name of its own and only then looks for
/// those of others, so of two at the same time at least one sees the other and steps back. A process
/// that is ended leaves its file, which doesn't count, because no id is used twice.
pub struct Lock(String);

impl Lock {
    pub fn take() -> Result<Self, Failure> {
        let deadline = clock() + LONGEST_WAIT;
        let own = process_id();
        loop {
            File::open(&lock_path(own), OpenFlags::WRITE | OpenFlags::CREATE)?;
            let lock = Self(lock_path(own));
            if !is_wanted_by_others(own)? {
                return Ok(lock);
            }
            drop(lock);
            if clock() >= deadline {
                return Err(Failure::Busy);
            }
            let mut byte = [0];
            random(&mut byte)?;
            sleep(SHORTEST_PAUSE + Duration::from_millis(byte[0].into()) / 4);
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        // If it stays, it doesn't count once this process has ended.
        if let Err(error) = files::remove(&self.0) {
            user::error_line!("{}: {}", self.0, user::message::describe(error));
        }
    }
}

fn is_wanted_by_others(own: u64) -> Result<bool, Error> {
    let others: Vec<u64> = lock_holders()?.into_iter().filter(|&holder| holder != own).collect();
    if others.is_empty() {
        return Ok(false);
    }
    for entry in process::list() {
        let entry = entry?;
        if process::is_running(&entry) && others.contains(&entry.id) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn read(path: &str) -> Result<Option<String>, Failure> {
    let file = match File::open_to_read(path) {
        Ok(file) => file,
        Err(Error::NotFound) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let size = file.status()?.size;
    if size > LONGEST_FILE {
        return Err(Failure::Damaged);
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size as usize).map_err(|_| Error::OutOfMemory)?;
    bytes.resize(size as usize, 0);
    let count = file.read_all(&mut bytes)?;
    bytes.truncate(count);
    String::from_utf8(bytes).map(Some).map_err(|_| Failure::Damaged)
}

/// Afterwards the path leads to the new text for good. If this fails or the power is lost, it leads
/// to all of the old or all of the new.
fn replace(path: &str, text: &str, _lock: &Lock) -> Result<(), Error> {
    let new = format!("{path}.new");
    File::create(&new)?.write_all(text.as_bytes())?;
    files::sync()?;
    files::rename(&new, path)?;
    files::sync()
}

/// Without a file there are no accounts yet.
pub fn read_accounts() -> Result<Accounts, Failure> {
    match read(ACCOUNTS)? {
        Some(text) => Ok(Accounts::parse(&text)?),
        None => Ok(Accounts::default()),
    }
}

pub fn write_accounts(accounts: &Accounts, lock: &Lock) -> Result<(), Error> {
    replace(ACCOUNTS, &accounts.to_text(), lock)
}

/// Changes the failures and returns what `change` does. A damaged file counts as empty, since
/// otherwise nobody could log in to repair it.
pub fn change_failures<T>(
    lock: &Lock,
    change: impl FnOnce(&mut Failures) -> T,
) -> Result<T, Failure> {
    let text = match read(FAILURES) {
        Err(Failure::Damaged) => None,
        result => result?,
    };
    let mut failures = text.and_then(|text| Failures::parse(&text).ok()).unwrap_or_default();
    let before = failures.clone();
    let result = change(&mut failures);
    if failures != before {
        replace(FAILURES, &failures.to_text(), lock)?;
    }
    Ok(result)
}

pub fn home(name: &str) -> String {
    format!("{HOMES}/{name}")
}

/// Makes the directory of a new account. One that is left from an attempt that didn't get further is
/// empty and is made again.
pub fn make_home(name: &str, user: u32) -> Result<(), Failure> {
    let home = home(name);
    match files::remove(&home) {
        Ok(()) | Err(Error::NotFound) => {}
        Err(Error::DirectoryNotEmpty) => return Err(Failure::HomeInUse),
        Err(error) => return Err(error.into()),
    }
    files::make_directory(&home)?;
    files::set_access(&home, Some(user), Some(Mode::PRIVATE_DIRECTORY))?;
    Ok(())
}
