//! What a drive says about itself.

use crate::drivers::block::SectorSize;
use crate::drivers::disk::printable_text;
use crate::drivers::dma::DmaBuffer;
use alloc::string::String;
use core::ops::Range;

pub const IDENTITY_SIZE: usize = 512;
const WORD_COUNT: usize = IDENTITY_SIZE / 2;

/// Numbers of words.
const GENERAL: usize = 0;
const SERIAL_NUMBER: Range<usize> = 10..20;
const MODEL: Range<usize> = 27..47;
const CAPABILITIES: usize = 49;
const COMMAND_SETS: usize = 83;
const CACHE_IN_USE: usize = 85;
const SECTOR_COUNT: usize = 100;
const SECTOR_SIZE: usize = 106;
const LOGICAL_SECTOR_WORDS: usize = 117;
const SECURITY: usize = 128;
const INTEGRITY: usize = 255;

const NOT_ATA: u16 = 1 << 15;
const HAS_DMA: u16 = 1 << 8;
const HAS_48_BIT_ADDRESSES: u16 = 1 << 10;
const HAS_FLUSH_EXT: u16 = 1 << 13;
const CACHE_ENABLED: u16 = 1 << 5;
const LARGE_LOGICAL_SECTORS: u16 = 1 << 12;
const LOCKED: u16 = 1 << 2;
/// Some words mean something only if their upper two bits are these.
const VALID_MASK: u16 = 0b11 << 14;
const VALID: u16 = 0b01 << 14;
const CHECKSUM_PRESENT: u16 = 0xa5;
/// Sector numbers in commands have 48 bits.
const MOST_SECTORS: u64 = 1 << 48;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriveIdentity {
    pub model: String,
    pub serial_number: String,
    pub sector_size: SectorSize,
    pub sector_count: u64,
    /// Whether the cache is on doesn't count, because that can change when the drive restarts.
    pub needs_flush: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentityError {
    Invalid(&'static str),
    Unsupported(&'static str),
}

impl DriveIdentity {
    /// Reads the answer to an identify command at `offset`.
    pub fn parse(memory: &DmaBuffer, offset: usize) -> Result<Self, IdentityError> {
        // The answer is read once, so that what was checked is what is used.
        let words: [u16; WORD_COUNT] =
            core::array::from_fn(|index| memory.read(offset + index * size_of::<u16>()));
        if words[INTEGRITY] & 0xff == CHECKSUM_PRESENT {
            let bytes = words.iter().flat_map(|word| word.to_le_bytes());
            if bytes.fold(0, u8::wrapping_add) != 0 {
                return Err(IdentityError::Invalid("the drive's identity has a wrong checksum"));
            }
        }
        if words[GENERAL] & NOT_ATA != 0 {
            return Err(IdentityError::Invalid("the drive's identity is not a disk's"));
        }
        let command_sets = words[COMMAND_SETS];
        let is_modern = command_sets & VALID_MASK == VALID
            && command_sets & HAS_48_BIT_ADDRESSES != 0
            && words[CAPABILITIES] & HAS_DMA != 0;
        if !is_modern {
            return Err(IdentityError::Unsupported("a drive without 48-bit addresses and DMA"));
        }
        if words[SECURITY] & LOCKED != 0 {
            return Err(IdentityError::Unsupported("a drive that is locked with a password"));
        }
        let has_cache = words[CACHE_IN_USE] & CACHE_ENABLED != 0;
        let can_flush = command_sets & HAS_FLUSH_EXT != 0;
        if has_cache && !can_flush {
            return Err(IdentityError::Unsupported("a drive whose cache can't be flushed"));
        }
        let sector_count = (0..4)
            .rev()
            .fold(0, |count, index| count << u16::BITS | u64::from(words[SECTOR_COUNT + index]));
        if sector_count == 0 || sector_count > MOST_SECTORS {
            return Err(IdentityError::Invalid("the number of the drive's sectors"));
        }
        Ok(Self {
            model: text(&words[MODEL]),
            serial_number: text(&words[SERIAL_NUMBER]),
            sector_size: sector_size(&words)?,
            sector_count,
            needs_flush: can_flush,
        })
    }
}

/// Each word has its first character in the upper half.
fn text(words: &[u16]) -> String {
    printable_text(words.iter().flat_map(|word| word.to_be_bytes()))
}

fn sector_size(words: &[u16; WORD_COUNT]) -> Result<SectorSize, IdentityError> {
    let description = words[SECTOR_SIZE];
    if description & VALID_MASK != VALID || description & LARGE_LOGICAL_SECTORS == 0 {
        return Ok(SectorSize::Bytes512);
    }
    let [low, high] = [0, 1].map(|index| u64::from(words[LOGICAL_SECTOR_WORDS + index]));
    SectorSize::from_bytes(2 * (high << u16::BITS | low))
        .ok_or(IdentityError::Unsupported("the size of the drive's sectors"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::dma::AddressWidth;

    const OFFSET: usize = 1024;

    /// Parses the identity of a plain drive after some words have been changed.
    fn parse(changes: &[(usize, u16)]) -> Result<DriveIdentity, IdentityError> {
        let mut memory = DmaBuffer::allocate(4096, AddressWidth::Bits64).unwrap();
        let mut put = |word: usize, value: u16| memory.write(OFFSET + 2 * word, value);
        for (index, pair) in b"AMRRWOETTS1-".chunks(2).enumerate() {
            put(10 + index, u16::from_le_bytes([pair[0], pair[1]]));
        }
        for index in 27..47 {
            put(index, 0x2020);
        }
        put(27, u16::from_be_bytes(*b"HD"));
        for (word, value) in
            [(49, 1 << 8 | 1 << 9), (83, 0x4000 | 1 << 10 | 1 << 13), (85, 1 << 5), (100, 0x8000)]
        {
            put(word, value);
        }
        changes.iter().for_each(|(word, value)| put(*word, *value));
        DriveIdentity::parse(&memory, OFFSET)
    }

    #[test]
    fn a_plain_drive_is_read() {
        let expected = DriveIdentity {
            model: "HD".into(),
            serial_number: "MARROWTEST-1".into(),
            sector_size: SectorSize::Bytes512,
            sector_count: 0x8000,
            needs_flush: true,
        };
        assert_eq!(parse(&[]), Ok(expected));
        assert_eq!(parse(&[(85, 0)]).map(|identity| identity.needs_flush), Ok(true));
        let without_cache = parse(&[(83, 0x4000 | 1 << 10), (85, 0)]);
        assert_eq!(without_cache.map(|identity| identity.needs_flush), Ok(false));
        assert_eq!(parse(&[(102, 1)]).map(|drive| drive.sector_count), Ok(0x1_0000_8000));
    }

    #[test]
    fn the_sector_size_counts_only_if_it_is_valid() {
        let size = |changes: &[(usize, u16)]| parse(changes).map(|drive| drive.sector_size);
        let large = 1 << 12;
        assert_eq!(size(&[(106, 0x4000 | large), (117, 2048)]), Ok(SectorSize::Bytes4096));
        assert_eq!(size(&[(106, large), (117, 2048)]), Ok(SectorSize::Bytes512));
        assert_eq!(size(&[(106, 0xffff), (117, 2048)]), Ok(SectorSize::Bytes512));
        assert_eq!(size(&[(106, 0x6003)]), Ok(SectorSize::Bytes512));
        for words in [0, 260, 0xffff] {
            assert!(size(&[(106, 0x4000 | large), (117, words)]).is_err());
            assert!(size(&[(106, 0x4000 | large), (117, 2048), (118, 1)]).is_err());
        }
    }

    #[test]
    fn unusable_drives_are_refused() {
        for changes in [
            [(0, 1 << 15)],
            [(49, 0)],
            [(83, 0x4000 | 1 << 13)],
            [(83, 0xffff)],
            [(83, 0x4000 | 1 << 10)],
            [(100, 0)],
            [(103, 1)],
            [(128, 0b110)],
            [(255, 0x00a5)],
        ] {
            assert!(parse(&changes).is_err(), "{changes:x?}");
        }
    }

    #[test]
    fn a_right_checksum_is_accepted() {
        let wrong = parse(&[(255, 0x00a5)]);
        assert!(matches!(wrong, Err(IdentityError::Invalid(_))));
        let has_right_one = |checksum: u16| parse(&[(255, checksum << 8 | 0xa5)]).is_ok();
        assert_eq!((0..256).filter(|checksum| has_right_one(*checksum)).count(), 1);
    }
}
