//! The hash of a password, as it is stored.

use argon2::{Block, Cost, Input, is_same_hash};
use core::fmt;

const FUNCTION: &str = "argon2id";
const VERSION: &str = "19";
pub const SALT_BYTES: usize = 16;
pub(crate) const HASH_BYTES: usize = 32;
/// What new hashes cost.
pub const COST: Cost = Cost { memory: 19 * 1024, passes: 2, lanes: 1 };
/// A file that asks for more is damaged. It would keep the login busy for minutes.
const HIGHEST_COST: Cost = Cost { memory: 64 * 1024, passes: 16, lanes: 4 };

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Secret {
    pub cost: Cost,
    pub salt: [u8; SALT_BYTES],
    pub(crate) hash: [u8; HASH_BYTES],
}

/// Shows nothing that helps to guess the password.
impl fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Secret").field("cost", &self.cost).finish_non_exhaustive()
    }
}

/// As in the file of the accounts.
impl fmt::Display for Secret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Cost { memory, passes, lanes } = self.cost;
        write!(formatter, "{FUNCTION} {VERSION} {memory} {passes} {lanes} ")?;
        self.salt.iter().try_for_each(|byte| write!(formatter, "{byte:02x}"))?;
        formatter.write_str(" ")?;
        self.hash.iter().try_for_each(|byte| write!(formatter, "{byte:02x}"))
    }
}

impl Secret {
    /// `memory` has `cost.memory` blocks. `None` if not, or if the cost isn't possible.
    pub fn new(
        password: &[u8],
        salt: [u8; SALT_BYTES],
        cost: Cost,
        memory: &mut [Block],
    ) -> Option<Self> {
        let mut hash = [0; HASH_BYTES];
        let input = Input { password, salt: &salt, ..Input::default() };
        argon2::hash(&input, cost, memory, &mut hash).ok()?;
        Some(Self { cost, salt, hash })
    }

    /// Whether it is that of `password`. `None` as for [`Self::new`].
    pub fn matches(&self, password: &[u8], memory: &mut [Block]) -> Option<bool> {
        let other = Self::new(password, self.salt, self.cost, memory)?;
        Some(is_same_hash(&self.hash, &other.hash))
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        let mut fields = text.split(' ');
        if fields.next()? != FUNCTION || fields.next()? != VERSION {
            return None;
        }
        let mut number = |highest| {
            let number = fields.next()?.parse().ok()?;
            (1..=highest).contains(&number).then_some(number)
        };
        let cost = Cost {
            memory: number(HIGHEST_COST.memory)?,
            passes: number(HIGHEST_COST.passes)?,
            lanes: number(HIGHEST_COST.lanes)?,
        };
        let salt = parse_hexadecimal(fields.next()?)?;
        let hash = parse_hexadecimal(fields.next()?)?;
        let is_possible = cost.memory >= 8 * cost.lanes && fields.next().is_none();
        is_possible.then_some(Self { cost, salt, hash })
    }
}

fn parse_hexadecimal<const LENGTH: usize>(text: &str) -> Option<[u8; LENGTH]> {
    let mut bytes = [0; LENGTH];
    if text.len() != 2 * LENGTH {
        return None;
    }
    for (byte, digits) in bytes.iter_mut().zip(text.as_bytes().chunks_exact(2)) {
        for digit in digits {
            *byte = *byte << 4 | char::from(*digit).to_digit(16)? as u8;
        }
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMALL: Cost = Cost { memory: 8, passes: 1, lanes: 1 };

    #[test]
    fn only_the_right_password_matches() {
        let mut memory = [Block::ZERO; 8];
        let secret = Secret::new(b"correct horse", [7; SALT_BYTES], SMALL, &mut memory).unwrap();
        assert_eq!(secret.matches(b"correct horse", &mut memory), Some(true));
        for wrong in [&b"correct hors"[..], b"Correct horse", b""] {
            assert_eq!(secret.matches(wrong, &mut memory), Some(false));
        }
        assert_eq!(secret.matches(b"correct horse", &mut memory[1..]), None);
        let other = Secret::new(b"correct horse", [8; SALT_BYTES], SMALL, &mut memory).unwrap();
        assert_ne!(secret.hash, other.hash);
    }

    #[test]
    fn costs_that_would_block_the_login_are_refused() {
        let text = |memory: u32, passes: u32, lanes: u32| {
            let secret = Secret {
                cost: Cost { memory, passes, lanes },
                salt: [1; SALT_BYTES],
                hash: [2; HASH_BYTES],
            };
            (std::format!("{secret}"), secret)
        };
        for (memory, passes, lanes) in [(8, 1, 1), (19 * 1024, 2, 1), (64 * 1024, 16, 4)] {
            let (text, secret) = text(memory, passes, lanes);
            assert_eq!(Secret::parse(&text), Some(secret));
        }
        for (memory, passes, lanes) in
            [(64 * 1024 + 1, 1, 1), (8, 17, 1), (64, 1, 5), (15, 1, 2), (8, 0, 1), (8, 1, 0)]
        {
            assert_eq!(Secret::parse(&text(memory, passes, lanes).0), None);
        }
    }

    #[test]
    fn debug_output_hides_salt_and_hash() {
        let secret = Secret { cost: SMALL, salt: [0xab; SALT_BYTES], hash: [0xcd; HASH_BYTES] };
        let shown = std::format!("{secret:?}");
        assert!(!shown.contains("171") && !shown.contains("205") && !shown.contains("ab"));
    }
}
