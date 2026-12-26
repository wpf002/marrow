//! How often a wrong password was given in a row.

use crate::{Damaged, MOST_ACCOUNTS, is_name};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use core::time::Duration;

/// Stands for all names without an account. It isn't a name itself.
const UNKNOWN: &str = "?";
/// So many attempts in a row are answered at once.
const FREE_ATTEMPTS: u32 = 2;
const LONGEST_DELAY: Duration = Duration::from_secs(30);

/// How long the answer to an attempt waits, if it is the one with this number since the last right
/// password.
pub fn delay(attempt: u32) -> Duration {
    let Some(doublings) = attempt.checked_sub(FREE_ATTEMPTS + 1) else { return Duration::ZERO };
    1_u64
        .checked_shl(doublings)
        .map_or(LONGEST_DELAY, |seconds| Duration::from_secs(seconds).min(LONGEST_DELAY))
}

/// Attempts in a row for each account that had any.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Failures(Vec<(String, u32)>);

impl Failures {
    pub fn parse(text: &str) -> Result<Self, Damaged> {
        let mut failures = Vec::new();
        for line in text.lines() {
            let (name, count) = line.split_once(' ').ok_or(Damaged)?;
            let count = count.parse().map_err(|_| Damaged)?;
            if !(is_name(name) || name == UNKNOWN) || failures.len() > MOST_ACCOUNTS {
                return Err(Damaged);
            }
            failures.push((name.into(), count));
        }
        Ok(Self(failures))
    }

    pub fn to_text(&self) -> String {
        let mut text = String::new();
        for (name, count) in &self.0 {
            writeln!(text, "{name} {count}").expect("a string takes all text");
        }
        text
    }

    /// Counts an attempt for an account, or for `None` if there is none with the name, and returns
    /// its number.
    pub fn count(&mut self, account: Option<&str>) -> u32 {
        let name = account.unwrap_or(UNKNOWN);
        if let Some((_, count)) = self.0.iter_mut().find(|(other, _)| other == name) {
            *count = count.saturating_add(1);
            return *count;
        }
        self.0.push((name.into(), 1));
        1
    }

    /// Forgets those of an account after a right password or when it is removed.
    pub fn clear(&mut self, account: &str) {
        self.0.retain(|(name, _)| name != account);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_delay_doubles_up_to_its_limit() {
        let seconds = |attempt| delay(attempt).as_secs();
        assert_eq!([0, 1, 2, 3, 4, 5, 6, 7, 8, 9].map(seconds), [0, 0, 0, 1, 2, 4, 8, 16, 30, 30]);
        assert_eq!([66, 67, 68, u32::MAX].map(seconds), [30; 4]);
    }

    #[test]
    fn each_account_has_its_own_count_and_unknown_names_share_one() {
        let mut failures = Failures::default();
        assert_eq!(
            [Some("ada"), Some("ada"), Some("bo"), None, None]
                .map(|account| failures.count(account)),
            [1, 2, 1, 1, 2]
        );
        failures.clear("ada");
        let mut failures = Failures::parse(&failures.to_text()).unwrap();
        assert_eq!(
            [Some("ada"), Some("bo"), None].map(|account| failures.count(account)),
            [1, 2, 3]
        );
    }

    #[test]
    fn the_highest_count_stays() {
        let mut failures = Failures::parse("ada 4294967295\n").unwrap();
        assert_eq!(failures.count(Some("ada")), u32::MAX);
        for damaged in ["ada", "ada x\n", "ada -1\n", "Ada 1\n", " 1\n"] {
            assert_eq!(Failures::parse(damaged), Err(Damaged), "{damaged}");
        }
    }
}
