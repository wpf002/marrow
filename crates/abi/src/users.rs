//! Users, and what they may do with files.

/// The kernel checks no permission of this user. `init` and the desktop run as it.
pub const SYSTEM_USER: u32 = 0;
/// The number of the first account. Those below are kept for the system.
pub const FIRST_USER: u32 = 1000;
/// Larger numbers are no users, so that [`Call::UserId`](crate::Call::UserId) can return two.
pub const LAST_USER: u32 = i32::MAX as u32;
/// Not a user. Stands for "as it is" in calls that take one.
pub const SAME_USER: u32 = u32::MAX;
/// Stands for "as it is" in calls that take the bits of a [`Mode`].
pub const SAME_MODE: u32 = u32::MAX;

/// What the owner of a file or directory and everybody else may do with it.
///
/// Reading a directory lists it, writing it adds, removes and renames entries, and running it leads
/// through it to what lies below.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode(u16);

impl Mode {
    pub const OWNER_READ: Self = Self(0o400);
    pub const OWNER_WRITE: Self = Self(0o200);
    pub const OWNER_RUN: Self = Self(0o100);
    pub const OTHERS_READ: Self = Self(0o004);
    pub const OTHERS_WRITE: Self = Self(0o002);
    pub const OTHERS_RUN: Self = Self(0o001);
    /// The program runs as the owner of its file. Only [`SYSTEM_USER`] can set this, and any change to
    /// the contents or the owner takes it away.
    pub const RUNS_AS_OWNER: Self = Self(0o4000);

    pub const NEW_FILE: Self = Self(0o604);
    pub const NEW_DIRECTORY: Self = Self(0o705);
    pub const PROGRAM: Self = Self(0o705);
    pub const PRIVATE_FILE: Self = Self(0o600);
    pub const PRIVATE_DIRECTORY: Self = Self(0o700);

    const ALL: u16 = 0o4707;

    /// `None` if a bit has no meaning.
    pub const fn from_bits(bits: u32) -> Option<Self> {
        if bits & !(Self::ALL as u32) == 0 { Some(Self(bits as u16)) } else { None }
    }

    pub const fn bits(self) -> u32 {
        self.0 as u32
    }

    /// Whether all of `mode` is set.
    pub const fn contains(self, mode: Self) -> bool {
        self.0 & mode.0 == mode.0
    }

    pub const fn with(self, mode: Self) -> Self {
        Self(self.0 | mode.0)
    }

    pub const fn without(self, mode: Self) -> Self {
        Self(self.0 & !mode.0)
    }
}

/// What somebody wants to do with a file or directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
    Run,
}

impl Access {
    /// Whether `user` may do this to something with that owner and mode. The owner's own rights count
    /// for the owner, even if others have more.
    pub const fn is_allowed(self, user: u32, owner: u32, mode: Mode) -> bool {
        if user == SYSTEM_USER {
            return true;
        }
        let (for_owner, for_others) = match self {
            Self::Read => (Mode::OWNER_READ, Mode::OTHERS_READ),
            Self::Write => (Mode::OWNER_WRITE, Mode::OTHERS_WRITE),
            Self::Run => (Mode::OWNER_RUN, Mode::OTHERS_RUN),
        };
        mode.contains(if user == owner { for_owner } else { for_others })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: u32 = FIRST_USER;
    const OTHER: u32 = FIRST_USER + 1;

    #[test]
    fn each_right_counts_for_its_own_user_and_action() {
        let actions = [Access::Read, Access::Write, Access::Run];
        let owner_bits = [Mode::OWNER_READ, Mode::OWNER_WRITE, Mode::OWNER_RUN];
        let other_bits = [Mode::OTHERS_READ, Mode::OTHERS_WRITE, Mode::OTHERS_RUN];
        for (index, action) in actions.into_iter().enumerate() {
            for (granted, (for_owner, for_others)) in owner_bits.iter().zip(other_bits).enumerate()
            {
                let is_granted = index == granted;
                assert_eq!(action.is_allowed(OWNER, OWNER, *for_owner), is_granted);
                assert!(!action.is_allowed(OTHER, OWNER, *for_owner));
                assert_eq!(action.is_allowed(OTHER, OWNER, for_others), is_granted);
                assert!(!action.is_allowed(OWNER, OWNER, for_others));
            }
            let nothing = Mode::PRIVATE_FILE.without(Mode::PRIVATE_FILE);
            assert!(action.is_allowed(SYSTEM_USER, OWNER, nothing));
        }
    }

    #[test]
    fn only_known_bits_are_a_mode() {
        for bits in 0..=u32::from(u16::MAX) {
            let is_known = bits & !0o4707 == 0;
            assert_eq!(Mode::from_bits(bits).map(Mode::bits), is_known.then_some(bits));
        }
        assert_eq!(Mode::from_bits(1 << 16), None);
        assert_eq!(Mode::from_bits(u32::MAX), None);
    }

    #[test]
    fn others_can_read_but_not_change_what_a_user_makes() {
        for mode in [Mode::NEW_FILE, Mode::NEW_DIRECTORY, Mode::PROGRAM] {
            assert!(Access::Read.is_allowed(OTHER, OWNER, mode));
            assert!(!Access::Write.is_allowed(OTHER, OWNER, mode));
            assert!(Access::Write.is_allowed(OWNER, OWNER, mode));
        }
        for mode in [Mode::PRIVATE_FILE, Mode::PRIVATE_DIRECTORY] {
            assert!(!Access::Read.is_allowed(OTHER, OWNER, mode));
            assert!(!Access::Run.is_allowed(OTHER, OWNER, mode));
        }
    }
}
