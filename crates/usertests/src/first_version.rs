//! A volume in the first version of MarrowFS, whose files have no owners. The code of commit 620342a
//! made it, since the current one can't: `/text`, the files `0` to `39` in `/many` that hold their
//! own names, and `/many/inner/holes`, which begins with a hole.

pub const VOLUME_BLOCKS: usize = 4096;
pub const TEXT: (&str, &[u8]) = ("/text", b"written before files had owners\n");
pub const NUMBERED_DIRECTORY: &str = "/many";
pub const NUMBERED_FILES: u32 = 40;
pub const INNER_DIRECTORY: &str = "/many/inner";
pub const FILE_WITH_HOLE: &str = "/many/inner/holes";
pub const HOLE_BYTES: u64 = 3_000_000;
pub const AFTER_HOLE: &[u8] = b"after a hole";

/// Made by the test on that volume.
pub const NEW: (&str, &[u8]) = ("/new", b"written since files have owners\n");
/// Gets the text above from the test.
pub const NEW_OWNER: u32 = 1000;

/// For each block that isn't all zeros its number, the count of bytes up to the last one that isn't
/// zero, and these bytes.
static BLOCKS: &[u8] = include_bytes!("version-1.blocks");

/// Calls `visit` with the number and the first bytes of each block. The rest of it is zero, and so
/// are all other blocks.
pub fn for_each_block(mut visit: impl FnMut(usize, &[u8])) {
    let mut rest = BLOCKS;
    while let Some((header, after)) = rest.split_first_chunk::<8>() {
        let header = u64::from_le_bytes(*header);
        let (contents, others) = after.split_at((header >> 32) as usize);
        visit(header as u32 as usize, contents);
        rest = others;
    }
}
