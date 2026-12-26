//! The accounts of the system: their file, the rules for names and passwords, and how long an answer
//! waits after failures.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod failures;
mod names;
mod secret;

pub use failures::{Failures, delay};
pub use names::{LONGEST_NAME, LONGEST_PASSWORD, SHORTEST_PASSWORD, is_name, is_password};
pub use secret::{COST, SALT_BYTES, Secret};

use abi::{FIRST_USER, SAME_USER};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

const NEXT_USER: &str = "next";
const ADMINISTRATOR: &str = "administrator";
const ORDINARY: &str = "user";
/// More would make the file longer than a program reads.
pub const MOST_ACCOUNTS: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub name: String,
    pub user: u32,
    pub is_administrator: bool,
    pub secret: Secret,
}

/// The file isn't one that this system has written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Damaged;

/// Why an account can't be added or removed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    BadName,
    AlreadyExists,
    TooMany,
    NotFound,
    /// Nobody could administer the system any more.
    LastAdministrator,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Accounts {
    /// The number of the next account. None is used twice, because files keep their owner's number
    /// when an account is removed.
    next_user: u32,
    accounts: Vec<Account>,
}

impl Default for Accounts {
    fn default() -> Self {
        Self { next_user: FIRST_USER, accounts: Vec::new() }
    }
}

impl Accounts {
    pub fn parse(text: &str) -> Result<Self, Damaged> {
        let mut lines = text.strip_suffix('\n').ok_or(Damaged)?.split('\n');
        let next_user = lines
            .next()
            .and_then(|line| line.strip_prefix(NEXT_USER)?.strip_prefix(' ')?.parse().ok())
            .ok_or(Damaged)?;
        let accounts: Vec<Account> =
            lines.map(|line| parse_account(line).ok_or(Damaged)).collect::<Result<_, _>>()?;
        // The last administrator is never removed, so a file without one has lost something. It must
        // not look like that of a new system, where anybody can become the first one.
        let is_new = accounts.is_empty() && next_user == FIRST_USER;
        let is_valid = (is_new || accounts.iter().any(|account| account.is_administrator))
            && accounts.len() <= MOST_ACCOUNTS
            && (FIRST_USER..SAME_USER).contains(&next_user)
            && accounts.iter().enumerate().all(|(index, account)| {
                (FIRST_USER..next_user).contains(&account.user)
                    && accounts[..index]
                        .iter()
                        .all(|other| other.name != account.name && other.user != account.user)
            });
        if is_valid { Ok(Self { next_user, accounts }) } else { Err(Damaged) }
    }

    pub fn to_text(&self) -> String {
        const TAKES_ALL: &str = "a string takes all text";
        let mut text = String::new();
        writeln!(text, "{NEXT_USER} {}", self.next_user).expect(TAKES_ALL);
        for account in &self.accounts {
            let role = if account.is_administrator { ADMINISTRATOR } else { ORDINARY };
            let Account { name, user, secret, .. } = account;
            writeln!(text, "{name} {user} {role} {secret}").expect(TAKES_ALL);
        }
        text
    }

    pub fn is_empty(&self) -> bool {
        self.accounts.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Account> {
        self.accounts.iter()
    }

    pub fn find(&self, name: &str) -> Option<&Account> {
        self.accounts.iter().find(|account| account.name == name)
    }

    pub fn find_user(&self, user: u32) -> Option<&Account> {
        self.accounts.iter().find(|account| account.user == user)
    }

    /// Adds an account and returns its number. The first one is an administrator.
    pub fn add(&mut self, name: &str, secret: Secret) -> Result<u32, Refusal> {
        if !is_name(name) {
            return Err(Refusal::BadName);
        }
        if self.find(name).is_some() {
            return Err(Refusal::AlreadyExists);
        }
        if self.accounts.len() == MOST_ACCOUNTS || self.next_user + 1 == SAME_USER {
            return Err(Refusal::TooMany);
        }
        let user = self.next_user;
        self.next_user += 1;
        let is_administrator = self.is_empty();
        self.accounts.push(Account { name: name.into(), user, is_administrator, secret });
        Ok(user)
    }

    pub fn remove(&mut self, name: &str) -> Result<Account, Refusal> {
        let index = self
            .accounts
            .iter()
            .position(|account| account.name == name)
            .ok_or(Refusal::NotFound)?;
        let is_last = self.accounts[index].is_administrator
            && self.accounts.iter().filter(|account| account.is_administrator).count() == 1;
        if is_last { Err(Refusal::LastAdministrator) } else { Ok(self.accounts.remove(index)) }
    }

    pub fn change_secret(&mut self, name: &str, secret: Secret) -> Result<(), Refusal> {
        let account = self.accounts.iter_mut().find(|account| account.name == name);
        account.ok_or(Refusal::NotFound)?.secret = secret;
        Ok(())
    }
}

fn parse_account(line: &str) -> Option<Account> {
    let mut fields = line.splitn(4, ' ');
    let name = fields.next().filter(|name| is_name(name))?;
    let user = fields.next()?.parse().ok()?;
    let is_administrator = match fields.next()? {
        ADMINISTRATOR => true,
        ORDINARY => false,
        _ => return None,
    };
    let secret = Secret::parse(fields.next()?)?;
    Some(Account { name: name.into(), user, is_administrator, secret })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret(number: u8) -> Secret {
        Secret { cost: COST, salt: [number; SALT_BYTES], hash: [!number; secret::HASH_BYTES] }
    }

    fn two_accounts() -> Accounts {
        let mut accounts = Accounts::default();
        assert_eq!(accounts.add("ada", secret(1)), Ok(FIRST_USER));
        assert_eq!(accounts.add("bo-2", secret(2)), Ok(FIRST_USER + 1));
        accounts
    }

    #[test]
    fn the_file_gives_back_what_was_written() {
        for accounts in [Accounts::default(), two_accounts()] {
            assert_eq!(Accounts::parse(&accounts.to_text()), Ok(accounts));
        }
        let text = two_accounts().to_text();
        assert!(text.starts_with("next 1002\nada 1000 administrator argon2id 19 19456 2 1 0101"));
        assert!(text.contains("\nbo-2 1001 user argon2id "));
    }

    #[test]
    fn a_damaged_file_is_refused_as_a_whole() {
        let text = two_accounts().to_text();
        for length in 0..text.len() {
            let has_administrator =
                text[..length].ends_with('\n') && text[..length].contains("ada");
            assert_eq!(Accounts::parse(&text[..length]).is_ok(), has_administrator, "{length}");
        }
        for (old, new) in [
            ("next 1002", "next 1001"),
            ("next 1002", "next 999"),
            ("next 1002", "next 4294967295"),
            ("bo-2", "ada"),
            ("bo-2", "Bo"),
            ("1001 user", "1000 user"),
            ("1001 user", "999 user"),
            ("1001 user", "0 user"),
            ("1001 user", "1001 system"),
            ("administrator", "user"),
            ("1001 user", "1001  user"),
            ("argon2id 19", "argon2id 16"),
            ("argon2id 19", "argon2i 19"),
        ] {
            let damaged = text.replacen(old, new, 1);
            assert_ne!(damaged, text);
            assert_eq!(Accounts::parse(&damaged), Err(Damaged), "{new}");
        }
        assert_eq!(Accounts::parse(&format!("{text}\n")), Err(Damaged));
    }

    #[test]
    fn only_the_first_account_is_an_administrator() {
        let accounts = two_accounts();
        assert!(accounts.find("ada").unwrap().is_administrator);
        assert!(!accounts.find("bo-2").unwrap().is_administrator);
        assert_eq!(accounts.find_user(FIRST_USER + 1).unwrap().name, "bo-2");
        assert_eq!(accounts.find("eve"), None);
    }

    #[test]
    fn refused_changes_leave_everything_as_it_was() {
        let mut accounts = two_accounts();
        let before = accounts.clone();
        assert_eq!(accounts.add("ada", secret(3)), Err(Refusal::AlreadyExists));
        assert_eq!(accounts.add("../ada", secret(3)), Err(Refusal::BadName));
        assert_eq!(accounts.remove("ada"), Err(Refusal::LastAdministrator));
        assert_eq!(accounts.remove("eve"), Err(Refusal::NotFound));
        assert_eq!(accounts.change_secret("eve", secret(3)), Err(Refusal::NotFound));
        assert_eq!(accounts, before);
        while accounts.iter().count() < MOST_ACCOUNTS {
            let name = format!("user{}", accounts.iter().count());
            accounts.add(&name, secret(3)).unwrap();
        }
        assert_eq!(accounts.add("one-more", secret(3)), Err(Refusal::TooMany));
        assert_eq!(Accounts::parse(&accounts.to_text()), Ok(accounts));
    }

    #[test]
    fn the_number_of_a_removed_account_is_not_used_again() {
        let mut accounts = two_accounts();
        assert_eq!(accounts.remove("bo-2").unwrap().user, FIRST_USER + 1);
        let mut accounts = Accounts::parse(&accounts.to_text()).unwrap();
        assert_eq!(accounts.add("bo-2", secret(4)), Ok(FIRST_USER + 2));
    }
}
