//! What a controller says about itself and its namespaces.

use crate::drivers::block::SectorSize;
use crate::drivers::disk::printable_text;
use crate::drivers::dma::{DmaBuffer, PAGE_SIZE};
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

const SERIAL_NUMBER: Range<usize> = 4..24;
const MODEL: Range<usize> = 24..64;
const LARGEST_TRANSFER: usize = 77;
const CONTROLLER_TYPE: usize = 111;
const NAMESPACE_COUNT: usize = 516;
const VOLATILE_WRITE_CACHE: usize = 525;

/// Controllers from before the field was introduced say zero.
const TYPE_NOT_REPORTED: u8 = 0;
const TYPE_IO: u8 = 1;

const FORMAT_COUNT: usize = 25;
const FORMAT_IN_USE: usize = 26;
const PROTECTION: usize = 29;
const FORMATS: usize = 128;
const PROTECTION_TYPE_MASK: u8 = 0b111;
const MOST_FORMATS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControllerIdentity {
    pub model: String,
    pub serial_number: String,
    /// The most that one command can move, in bytes.
    pub most_bytes: Option<usize>,
    /// Identifiers of namespaces are not larger than this.
    pub namespace_count: u32,
    pub has_volatile_cache: bool,
    pub does_io: bool,
}

impl ControllerIdentity {
    pub fn parse(page: &DmaBuffer, smallest_page_size: usize) -> Self {
        let text = |range: Range<usize>| printable_text(range.map(|offset| page.read(offset)));
        let transfer_shift = u32::from(page.read::<u8>(LARGEST_TRANSFER));
        let controller_type = page.read::<u8>(CONTROLLER_TYPE);
        Self {
            model: text(MODEL),
            serial_number: text(SERIAL_NUMBER),
            // More than the number of bits is no limit in practice either.
            most_bytes: (transfer_shift != 0)
                .then(|| smallest_page_size.checked_mul(1_usize.checked_shl(transfer_shift)?))
                .flatten(),
            namespace_count: page.read(NAMESPACE_COUNT),
            has_volatile_cache: page.read::<u8>(VOLATILE_WRITE_CACHE) & 1 != 0,
            does_io: matches!(controller_type, TYPE_NOT_REPORTED | TYPE_IO),
        }
    }
}

/// Reads a list of active namespaces. It must be in ascending order and ends with a zero or with the
/// page. What comes after an entry that can't be right is ignored.
pub fn parse_namespace_list(page: &DmaBuffer, namespace_count: u32) -> Vec<u32> {
    let mut last = 0;
    (0..PAGE_SIZE)
        .step_by(size_of::<u32>())
        .map(|offset| page.read::<u32>(offset))
        .take_while(|&id| {
            let is_next = id > last && id <= namespace_count;
            last = id;
            is_next
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Namespace {
    pub sector_size: SectorSize,
    pub sector_count: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamespaceError {
    /// The identifier belongs to no active namespace.
    Inactive,
    Unusable(&'static str),
}

impl Namespace {
    pub fn parse(page: &DmaBuffer) -> Result<Self, NamespaceError> {
        let sector_count: u64 = page.read(0);
        if sector_count == 0 {
            return Err(NamespaceError::Inactive);
        }
        let format_in_use: u8 = page.read(FORMAT_IN_USE);
        let format_count = usize::from(page.read::<u8>(FORMAT_COUNT)) + 1;
        // The upper bits have a meaning only if there are that many formats.
        let upper_bits = if format_count > 16 { usize::from(format_in_use >> 5 & 0b11) } else { 0 };
        let format = upper_bits << 4 | usize::from(format_in_use & 0b1111);
        if format >= format_count.min(MOST_FORMATS) {
            return Err(NamespaceError::Unusable("the format in use doesn't exist"));
        }
        let description: u32 = page.read(FORMATS + format * size_of::<u32>());
        let metadata_size = description & 0xffff;
        let size_shift = description >> 16 & 0xff;
        if metadata_size != 0 {
            return Err(NamespaceError::Unusable("sectors with metadata"));
        }
        if page.read::<u8>(PROTECTION) & PROTECTION_TYPE_MASK != 0 {
            return Err(NamespaceError::Unusable("sectors with protection information"));
        }
        let sector_size = 1_u64
            .checked_shl(size_shift)
            .and_then(SectorSize::from_bytes)
            .ok_or(NamespaceError::Unusable("the size of its sectors"))?;
        if sector_count.checked_mul(sector_size.bytes() as u64).is_none() {
            return Err(NamespaceError::Unusable("its size"));
        }
        Ok(Self { sector_size, sector_count })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::dma::AddressWidth;

    fn page() -> DmaBuffer {
        DmaBuffer::allocate(PAGE_SIZE, AddressWidth::Bits64).unwrap()
    }

    #[test]
    fn a_controller_is_read() {
        let mut page = page();
        page.copy_from(4, b"MARROWTEST-1        ");
        page.copy_from(24, b"QEMU NVMe Ctrl                          ");
        page.write(77, 1_u8);
        page.write(516, 256_u32);
        page.write(525, 0b111_u8);
        let identity = ControllerIdentity::parse(&page, PAGE_SIZE);
        assert_eq!(
            identity,
            ControllerIdentity {
                model: "QEMU NVMe Ctrl".into(),
                serial_number: "MARROWTEST-1".into(),
                most_bytes: Some(8192),
                namespace_count: 256,
                has_volatile_cache: true,
                does_io: true,
            }
        );
        page.write(111, 2_u8);
        assert!(!ControllerIdentity::parse(&page, PAGE_SIZE).does_io);
        for (shift, most_bytes) in [(0, None), (51, Some(1 << 63)), (52, None), (255, None)] {
            page.write(77, shift as u8);
            assert_eq!(ControllerIdentity::parse(&page, PAGE_SIZE).most_bytes, most_bytes);
        }
    }

    #[test]
    fn a_namespace_list_ends_at_the_first_entry_that_is_not_larger() {
        let list = |entries: &[u32], count| {
            let mut page = page();
            for (index, entry) in entries.iter().enumerate() {
                page.write(index * 4, *entry);
            }
            parse_namespace_list(&page, count)
        };
        assert_eq!(list(&[1, 2, 7], 256), [1, 2, 7]);
        assert_eq!(list(&[1, 2, 2, 3], 256), [1, 2]);
        assert_eq!(list(&[5, 257, 6], 256), [5]);
        assert_eq!(list(&[u32::MAX], 256), []);
        let full: Vec<u32> = (1..=1024).collect();
        assert_eq!(list(&full, u32::MAX), full);
    }

    #[test]
    fn only_plain_namespaces_are_usable() {
        let mut page = page();
        assert_eq!(Namespace::parse(&page), Err(NamespaceError::Inactive));
        page.write(0, 1000_u64);
        page.write(FORMAT_COUNT, 2_u8);
        for (format, description) in [(0, 9_u32 << 16), (1, 12 << 16), (2, 9 << 16 | 8)] {
            page.write(FORMATS + 4 * format, description);
        }
        let parse = |page: &mut DmaBuffer, format: u8| {
            page.write(FORMAT_IN_USE, format);
            Namespace::parse(page)
        };
        let namespace = |sector_size| Ok(Namespace { sector_size, sector_count: 1000 });
        assert_eq!(parse(&mut page, 0), namespace(SectorSize::Bytes512));
        assert_eq!(parse(&mut page, 1), namespace(SectorSize::Bytes4096));
        // The upper bits are reserved with so few formats.
        assert_eq!(parse(&mut page, 1 << 5 | 1), namespace(SectorSize::Bytes4096));
        let is_unusable = |result| matches!(result, Err(NamespaceError::Unusable(_)));
        assert!(is_unusable(parse(&mut page, 2)));
        assert!(is_unusable(parse(&mut page, 3)));
        page.write(PROTECTION, 1_u8);
        assert!(is_unusable(parse(&mut page, 0)));
        page.write(PROTECTION, 0_u8);
        for shift in [0_u32, 8, 13, 64, 255] {
            page.write(FORMATS, shift << 16);
            assert!(is_unusable(parse(&mut page, 0)), "{shift}");
        }
        page.write(FORMATS, 9_u32 << 16);
        page.write(0, u64::MAX);
        assert!(is_unusable(parse(&mut page, 0)));
    }

    #[test]
    fn many_formats_use_the_upper_bits() {
        let mut page = page();
        page.write(0, 5_u64);
        page.write(FORMAT_COUNT, 255_u8);
        page.write(FORMAT_IN_USE, 0b0110_1111_u8);
        page.write(FORMATS + 4 * 63, 12_u32 << 16);
        assert_eq!(
            Namespace::parse(&page),
            Ok(Namespace { sector_size: SectorSize::Bytes4096, sector_count: 5 })
        );
    }
}
