//! Checks passwords, and makes and changes accounts.

use crate::password;
use crate::request::Failure;
use crate::store::{self, Lock};
use accounts::{Account, Refusal, delay, is_name, is_password};
use user::process;
use user::system::sleep;

/// Checks a password and returns the account. The answer waits after failures.
pub fn verify(name: &str, password: &[u8]) -> Result<Account, Failure> {
    let account = store::read_accounts()?.find(name).cloned();
    let known_name = account.as_ref().map(|account| account.name.as_str());
    // Before the check, so that ending this program early doesn't save anybody a failure.
    let attempt = store::change_failures(&Lock::take()?, |failures| failures.count(known_name))?;
    sleep(delay(attempt));
    let is_right = password::matches(password, account.as_ref().map(|account| &account.secret))?;
    let account = account.filter(|_| is_right).ok_or(Failure::Wrong)?;
    store::change_failures(&Lock::take()?, |failures| failures.clear(&account.name))?;
    Ok(account)
}

/// Whether nobody has made an account yet.
pub fn is_new_system() -> Result<bool, Failure> {
    Ok(store::read_accounts()?.is_empty())
}

/// Makes the first account, an administrator, and returns its number.
pub fn create_first(name: &str, password: &[u8]) -> Result<u32, Failure> {
    create(name, password, true)
}

/// Makes one more account and returns its number.
pub fn create_next(name: &str, password: &[u8]) -> Result<u32, Failure> {
    create(name, password, false)
}

fn create(name: &str, password: &[u8], must_be_first: bool) -> Result<u32, Failure> {
    if !is_name(name) {
        return Err(Failure::BadName);
    }
    if !is_password(password) {
        return Err(Failure::BadPassword);
    }
    let secret = password::hash(password)?;
    let lock = Lock::take()?;
    let mut accounts = store::read_accounts()?;
    if must_be_first && !accounts.is_empty() {
        return Err(Failure::Exists);
    }
    let user = accounts.add(name, secret)?;
    store::make_home(name, user)?;
    store::write_accounts(&accounts, &lock)?;
    Ok(user)
}

pub fn change_password(name: &str, password: &[u8]) -> Result<(), Failure> {
    if !is_password(password) {
        return Err(Failure::BadPassword);
    }
    let secret = password::hash(password)?;
    let lock = Lock::take()?;
    let mut accounts = store::read_accounts()?;
    accounts.change_secret(name, secret)?;
    store::write_accounts(&accounts, &lock)?;
    store::change_failures(&lock, |failures| failures.clear(name))
}

/// Removes an account that has no running process. Its files stay.
pub fn remove(name: &str) -> Result<(), Failure> {
    let lock = Lock::take()?;
    let mut accounts = store::read_accounts()?;
    let user = accounts.find(name).ok_or(Refusal::NotFound)?.user;
    for entry in process::list() {
        let entry = entry?;
        if entry.user == user && process::is_running(&entry) {
            return Err(Failure::LoggedIn);
        }
    }
    accounts.remove(name)?;
    store::write_accounts(&accounts, &lock)?;
    store::change_failures(&lock, |failures| failures.clear(name))
}
