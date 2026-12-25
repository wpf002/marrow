//! Checks which user programs a kernel holds.

use std::fs;
use std::path::Path;

use usertests::TEST_PROGRAMS;

/// Fails if the released kernel holds a test program, or if the other one lacks any, since then the
/// search would prove nothing.
pub fn check(released: &Path, guest_test: &Path, programs: &Path) -> Result<(), String> {
    let released_kernel = read(released)?;
    let guest_test_kernel = read(guest_test)?;
    for name in TEST_PROGRAMS {
        let program = read(&programs.join(name))?;
        if contains(&released_kernel, &program) {
            return Err(format!("{} holds the test program {name}", released.display()));
        }
        if !contains(&guest_test_kernel, &program) {
            return Err(format!("{} lacks the test program {name}", guest_test.display()));
        }
    }
    Ok(())
}

fn contains(file: &[u8], part: &[u8]) -> bool {
    !part.is_empty() && file.windows(part.len()).any(|window| window == part)
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_found_only_as_a_whole() {
        assert!(contains(b"kernel PROGRAM text", b"PROGRAM"));
        assert!(contains(b"PROGRAM", b"PROGRAM"));
        assert!(!contains(b"kernel PROGRAN text", b"PROGRAM"));
        assert!(!contains(b"PRO", b"PROGRAM"));
        assert!(!contains(b"kernel", b""));
    }
}
