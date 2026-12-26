//! What the programs for files write, for those who read it back: other programs, after a restart,
//! and the host.

/// Arguments of `files`.
pub mod argument {
    /// Writes everything in [`super::TREE`], in the ways that the names tell, and syncs.
    pub const WRITE: u64 = 0;
    /// Finds exactly that.
    pub const CHECK: u64 = 1;
    /// Fills the disk, and removes what filled it.
    pub const FILL: u64 = 2;
    /// Tries to change a filesystem that can only be read.
    pub const READ_ONLY: u64 = 3;
    /// Syncs without a change of its own, which must succeed.
    pub const SYNC: u64 = 4;
    /// Syncs a change while the disk doesn't answer, and again until that works.
    pub const SYNC_SILENT_DISK: u64 = 5;
    /// Reads what is damaged and what lies beside it.
    pub const READ_DAMAGED: u64 = 6;
    /// Checks the volume of [`crate::first_version`]. The first time it changes that as well, and
    /// later it finds the changes.
    pub const FIRST_VERSION: u64 = 7;
    /// Works alone in a directory named after the low bits.
    pub const WORK: u64 = 1 << 32;
    /// Changes a file and syncs, which must fail with the error whose negated number is in the low
    /// bits. The file is named after that number.
    pub const FAILING_SYNC: u64 = 1 << 33;
}

/// `files` logs this before the disk must stop to answer.
pub const SILENCE_WANTED: &str = "the disk may fall silent";
pub const ANSWERS_WANTED: &str = "the disk may answer again";
/// How large the file of [`argument::FAILING_SYNC`] is. It has the seed of its error.
pub const FAILING_SYNC_BYTES: usize = 100_000;

pub const BROKEN_DIRECTORY: &str = "/broken";
/// Lies in it. The host finds the block to damage by this name.
pub const NAME_IN_BROKEN_DIRECTORY: &str = "marker-in-the-broken-directory";
/// Its inode is damaged. The host finds that by the size.
pub const BROKEN_FILE: &str = "/broken-file";
pub const BROKEN_FILE_BYTES: u64 = 0x0123_4567;
pub const INTACT_FILE: &str = "/intact";
pub const INTACT_SEED: u64 = 77;
pub const INTACT_BYTES: usize = 9000;

/// Writes the bytes that a file with this seed has from `offset` on.
pub fn fill_pattern(seed: u64, offset: u64, target: &mut [u8]) {
    const WORD: u64 = 8;
    let mut word = [0; WORD as usize];
    let mut is_first = true;
    for (position, byte) in (offset..).zip(target) {
        if is_first || position.is_multiple_of(WORD) {
            word = mix(seed, position / WORD).to_le_bytes();
            is_first = false;
        }
        *byte = word[(position % WORD) as usize];
    }
}

fn mix(seed: u64, index: u64) -> u64 {
    let mut word = (seed << 40 ^ index ^ 1 << 63).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    word = (word ^ word >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    word ^ word >> 27
}

/// Part of a file with a seed of its own.
#[derive(Clone, Copy, Debug)]
pub struct Extent {
    pub start: u64,
    pub length: u64,
    pub seed: u64,
}

const fn extent(start: u64, length: u64, seed: u64) -> Extent {
    Extent { start, length, seed }
}

#[derive(Clone, Copy, Debug)]
pub struct TestFile {
    pub path: &'static str,
    /// Later ones cover earlier ones. The gaps are zero, and the last one to end ends the file.
    pub extents: &'static [Extent],
}

impl TestFile {
    pub fn size(&self) -> u64 {
        self.extents.iter().map(|extent| extent.start + extent.length).max().unwrap_or(0)
    }

    /// Writes what the file must hold from `offset` on.
    pub fn fill_expected(&self, offset: u64, target: &mut [u8]) {
        target.fill(0);
        let end = offset + target.len() as u64;
        for extent in self.extents {
            let first = extent.start.max(offset);
            let last = (extent.start + extent.length).min(end);
            if first < last {
                let part = &mut target[(first - offset) as usize..(last - offset) as usize];
                fill_pattern(extent.seed, first, part);
            }
        }
    }
}

const MIB: u64 = 1 << 20;

pub const SMALL: TestFile = TestFile { path: "/small", extents: &[extent(0, 100, 1)] };
pub const EMPTY: TestFile = TestFile { path: "/empty", extents: &[] };
pub const LARGE: TestFile = TestFile { path: "/large", extents: &[extent(0, 5 * MIB + 123, 2)] };
pub const NESTED: TestFile =
    TestFile { path: "/one/two/three/nested", extents: &[extent(0, 3 * 4096, 3)] };
pub const RENAMED: TestFile = TestFile { path: "/one/renamed", extents: &[extent(0, 70_000, 4)] };
pub const REPLACED: TestFile = TestFile { path: "/replaced", extents: &[extent(0, 5000, 5)] };
pub const APPENDED: TestFile = TestFile {
    path: "/appended",
    extents: &[extent(0, 5000, 6), extent(5000, 5000, 7), extent(10_000, 66_000, 8)],
};
pub const OVERWRITTEN: TestFile =
    TestFile { path: "/overwritten", extents: &[extent(0, 200_000, 9), extent(4095, 130_002, 10)] };
/// The hole is longer than what one block of pointers covers.
pub const WITH_HOLES: TestFile =
    TestFile { path: "/with-holes", extents: &[extent(10, 10, 11), extent(3 * MIB + 5, 1000, 12)] };

pub const TREE: [&TestFile; 9] =
    [&SMALL, &EMPTY, &LARGE, &NESTED, &RENAMED, &REPLACED, &APPENDED, &OVERWRITTEN, &WITH_HOLES];
pub const DIRECTORIES: [&str; 4] = ["/one", "/one/two", "/one/two/three", CROWDED];
/// Holds [`CROWDED_FILES`] files. The name of each is its number, its size a hundred times that,
/// and its seed [`CROWDED_SEED`] more.
pub const CROWDED: &str = "/crowded";
pub const CROWDED_FILES: u64 = 100;
pub const CROWDED_SEED: u64 = 1000;
/// Were removed, or have another name now.
pub const ABSENT: [&str; 4] = ["/removed", "/removed-directory", "/before", "/replacement"];

/// `rounds` rewrites its files over and over, each time with the next number as their seed. The host
/// cuts the power meanwhile.
pub mod rounds {
    /// Finds out in which round the files are, and goes on from there without end.
    pub const RUN: u64 = 0;
    /// Only finds out.
    pub const CHECK: u64 = 1;
    /// `found 3 2`: the rounds of the first and of the last file.
    pub const FOUND_PREFIX: &str = "found ";
    /// `safe 3`: a sync after that round has succeeded.
    pub const SAFE_PREFIX: &str = "safe ";
}

/// Arguments of `holder`, which ends while it has files open.
pub mod holder {
    /// Starts the others, and removes their files before it waits for them.
    pub const PARENT: u64 = 0;
    /// Must see nothing of what its parent has open. The low bits are the number of descriptors.
    pub const STRANGER: u64 = 1 << 32;
    /// `EXIT | number` and `FAULT | number`: how it ends. The number is in the name of its file.
    pub const EXIT: u64 = 2 << 32;
    pub const FAULT: u64 = 3 << 32;
    pub const ROUNDS: u64 = 6;
    pub const CHILDREN: u64 = 8;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pattern_depends_on_the_place_and_not_on_the_piece() {
        let mut whole = [0; 100];
        fill_pattern(3, 0, &mut whole);
        for start in 0..20 {
            let mut part = [0; 50];
            fill_pattern(3, start as u64, &mut part);
            assert_eq!(part, whole[start..start + 50]);
        }
        let mut other = [0; 100];
        fill_pattern(4, 0, &mut other);
        assert!(whole.iter().zip(&other).filter(|(left, right)| left == right).count() < 10);
        assert!(whole.iter().filter(|&&byte| byte == 0).count() < 10);
    }

    #[test]
    fn later_extents_cover_earlier_ones_and_gaps_are_zero() {
        const FILE: TestFile =
            TestFile { path: "", extents: &[extent(4, 20, 1), extent(10, 5, 2), extent(30, 2, 1)] };
        assert_eq!(FILE.size(), 32);
        let mut patterns = [[0; 40]; 2];
        fill_pattern(1, 0, &mut patterns[0]);
        fill_pattern(2, 0, &mut patterns[1]);
        let expected: Vec<u8> = (0..32)
            .map(|index| match index {
                10..15 => patterns[1][index],
                4..24 | 30..32 => patterns[0][index],
                _ => 0,
            })
            .collect();
        for start in 0..32 {
            let mut part = vec![0xaa; 32 - start];
            FILE.fill_expected(start as u64, &mut part);
            assert_eq!(part, expected[start..]);
        }
        assert_eq!(EMPTY.size(), 0);
    }
}
