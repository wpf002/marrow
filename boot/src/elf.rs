//! Validates the kernel ELF file and describes the segments to load.

use crate::paging::Permissions;
use alloc::vec::Vec;
use bootinfo::layout::{KERNEL_IMAGE_BASE, PAGE_SIZE};
use core::fmt;
use core::ops::Range;

/// The last page of the address space stays unused so that a segment's end never wraps to 0.
const KERNEL_IMAGE_END: u64 = u64::MAX - PAGE_SIZE + 1;

const FILE_HEADER_SIZE: usize = 64;
const PROGRAM_HEADER_SIZE: usize = 56;

const FILE_MAGIC: [u8; 4] = *b"\x7fELF";
const CLASS_64_BIT: u8 = 2;
const LITTLE_ENDIAN: u8 = 1;
const CURRENT_VERSION: u8 = 1;
const TYPE_EXECUTABLE: u16 = 2;
const MACHINE_X86_64: u16 = 62;
const SEGMENT_LOAD: u32 = 1;
const FLAG_EXECUTE: u32 = 1;
const FLAG_WRITE: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElfError {
    TooShort,
    Magic([u8; 4]),
    Class(u8),
    Endianness(u8),
    Version(u8),
    Type(u16),
    Machine(u16),
    ProgramHeaderSize(u16),
    ProgramHeadersOutOfBounds,
    NoLoadSegments,
    SegmentDataOutOfBounds { virtual_address: u64 },
    FileSizeExceedsMemorySize { virtual_address: u64 },
    MisalignedSegment { virtual_address: u64 },
    SegmentOutsideImageRange { virtual_address: u64 },
    WritableAndExecutable { virtual_address: u64 },
    OverlappingSegments { virtual_address: u64 },
    EntryNotExecutable(u64),
}

impl fmt::Display for ElfError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort => write!(formatter, "file is shorter than an ELF header"),
            Self::Magic(magic) => write!(formatter, "wrong magic {magic:02x?}"),
            Self::Class(class) => write!(formatter, "class {class} is not 64-bit"),
            Self::Endianness(order) => write!(formatter, "byte order {order} is not little-endian"),
            Self::Version(version) => write!(formatter, "unknown ELF version {version}"),
            Self::Type(kind) => write!(formatter, "type {kind} is not a static executable"),
            Self::Machine(machine) => write!(formatter, "machine {machine} is not x86_64"),
            Self::ProgramHeaderSize(size) => write!(formatter, "program header size {size}"),
            Self::ProgramHeadersOutOfBounds => write!(formatter, "program headers exceed the file"),
            Self::NoLoadSegments => write!(formatter, "no loadable segments"),
            Self::SegmentDataOutOfBounds { virtual_address } => {
                write!(formatter, "data of segment {virtual_address:#x} exceeds the file")
            }
            Self::FileSizeExceedsMemorySize { virtual_address } => {
                write!(formatter, "segment {virtual_address:#x} has more file than memory bytes")
            }
            Self::MisalignedSegment { virtual_address } => {
                write!(formatter, "segment {virtual_address:#x} is not page-aligned")
            }
            Self::SegmentOutsideImageRange { virtual_address } => {
                write!(formatter, "segment {virtual_address:#x} is outside the kernel image range")
            }
            Self::WritableAndExecutable { virtual_address } => {
                write!(formatter, "segment {virtual_address:#x} is writable and executable")
            }
            Self::OverlappingSegments { virtual_address } => {
                write!(formatter, "segment {virtual_address:#x} shares a page with another")
            }
            Self::EntryNotExecutable(entry) => {
                write!(formatter, "entry point {entry:#x} is not in executable code")
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment<'a> {
    /// Page-aligned.
    pub virtual_address: u64,
    /// Bytes to copy to the start of the segment.
    pub data: &'a [u8],
    /// Size in memory. Whatever `data` doesn't fill is zero.
    pub memory_size: u64,
    pub permissions: Permissions,
}

impl Segment<'_> {
    /// Size in memory, rounded up to whole pages.
    pub const fn mapped_size(&self) -> u64 {
        self.memory_size.next_multiple_of(PAGE_SIZE)
    }

    const fn mapped_end(&self) -> u64 {
        self.virtual_address + self.mapped_size()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KernelImage<'a> {
    pub entry: u64,
    /// Sorted by address, on disjoint pages, never empty.
    pub segments: Vec<Segment<'a>>,
}

impl<'a> KernelImage<'a> {
    pub fn parse(file: &'a [u8]) -> Result<Self, ElfError> {
        let header = file.first_chunk::<FILE_HEADER_SIZE>().ok_or(ElfError::TooShort)?;
        check_file_header(header)?;

        let mut segments = Vec::new();
        for program_header in program_headers(file, header)? {
            if read_u32(program_header, 0) != SEGMENT_LOAD {
                continue;
            }
            if let Some(segment) = parse_segment(file, program_header)? {
                segments.push(segment);
            }
        }
        segments.sort_unstable_by_key(|segment| segment.virtual_address);
        if segments.is_empty() {
            return Err(ElfError::NoLoadSegments);
        }
        if let Some(pair) =
            segments.windows(2).find(|pair| pair[0].mapped_end() > pair[1].virtual_address)
        {
            return Err(ElfError::OverlappingSegments { virtual_address: pair[1].virtual_address });
        }

        let entry = read_u64(header, 24);
        if !segments.iter().any(|segment| holds_code_at(segment, entry)) {
            return Err(ElfError::EntryNotExecutable(entry));
        }
        Ok(Self { entry, segments })
    }

    /// The pages from the start of the first segment to the end of the last.
    pub fn address_range(&self) -> Range<u64> {
        match (self.segments.first(), self.segments.last()) {
            (Some(first), Some(last)) => first.virtual_address..last.mapped_end(),
            _ => 0..0,
        }
    }
}

/// Only bytes that come from the file count as code, since zero-filled memory holds none.
fn holds_code_at(segment: &Segment, address: u64) -> bool {
    let code = segment.virtual_address..segment.virtual_address + segment.data.len() as u64;
    segment.permissions == Permissions::ReadExecute && code.contains(&address)
}

fn check_file_header(header: &[u8; FILE_HEADER_SIZE]) -> Result<(), ElfError> {
    let magic = [header[0], header[1], header[2], header[3]];
    if magic != FILE_MAGIC {
        return Err(ElfError::Magic(magic));
    }
    if header[4] != CLASS_64_BIT {
        return Err(ElfError::Class(header[4]));
    }
    if header[5] != LITTLE_ENDIAN {
        return Err(ElfError::Endianness(header[5]));
    }
    if header[6] != CURRENT_VERSION {
        return Err(ElfError::Version(header[6]));
    }
    let file_type = read_u16(header, 16);
    if file_type != TYPE_EXECUTABLE {
        return Err(ElfError::Type(file_type));
    }
    let machine = read_u16(header, 18);
    if machine != MACHINE_X86_64 {
        return Err(ElfError::Machine(machine));
    }
    Ok(())
}

fn program_headers<'a>(
    file: &'a [u8],
    header: &[u8; FILE_HEADER_SIZE],
) -> Result<impl Iterator<Item = &'a [u8]>, ElfError> {
    let entry_size = read_u16(header, 54);
    if usize::from(entry_size) != PROGRAM_HEADER_SIZE {
        return Err(ElfError::ProgramHeaderSize(entry_size));
    }
    let byte_length = u64::from(entry_size) * u64::from(read_u16(header, 56));
    let table = file_range(file, read_u64(header, 32), byte_length)
        .ok_or(ElfError::ProgramHeadersOutOfBounds)?;
    Ok(table.chunks_exact(PROGRAM_HEADER_SIZE))
}

/// Returns `None` for a segment that occupies no memory.
fn parse_segment<'a>(
    file: &'a [u8],
    program_header: &[u8],
) -> Result<Option<Segment<'a>>, ElfError> {
    let flags = read_u32(program_header, 4);
    let file_offset = read_u64(program_header, 8);
    let virtual_address = read_u64(program_header, 16);
    let file_size = read_u64(program_header, 32);
    let memory_size = read_u64(program_header, 40);

    if file_size > memory_size {
        return Err(ElfError::FileSizeExceedsMemorySize { virtual_address });
    }
    if memory_size == 0 {
        return Ok(None);
    }
    if !virtual_address.is_multiple_of(PAGE_SIZE) {
        return Err(ElfError::MisalignedSegment { virtual_address });
    }
    let fits_image_range = virtual_address >= KERNEL_IMAGE_BASE
        && virtual_address.checked_add(memory_size).is_some_and(|end| end <= KERNEL_IMAGE_END);
    if !fits_image_range {
        return Err(ElfError::SegmentOutsideImageRange { virtual_address });
    }
    let permissions = match (flags & FLAG_WRITE != 0, flags & FLAG_EXECUTE != 0) {
        (true, true) => return Err(ElfError::WritableAndExecutable { virtual_address }),
        (true, false) => Permissions::ReadWrite,
        (false, true) => Permissions::ReadExecute,
        (false, false) => Permissions::ReadOnly,
    };
    let data = file_range(file, file_offset, file_size)
        .ok_or(ElfError::SegmentDataOutOfBounds { virtual_address })?;
    Ok(Some(Segment { virtual_address, data, memory_size, permissions }))
}

fn file_range(file: &[u8], offset: u64, byte_length: u64) -> Option<&[u8]> {
    let start = usize::try_from(offset).ok()?;
    let end = usize::try_from(offset.checked_add(byte_length)?).ok()?;
    file.get(start..end)
}

/// Reads a field at a fixed offset. Callers pass a header whose full size was checked.
fn read_bytes<const SIZE: usize>(header: &[u8], offset: usize) -> [u8; SIZE] {
    core::array::from_fn(|index| header[offset + index])
}

fn read_u16(header: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(read_bytes(header, offset))
}

fn read_u32(header: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(read_bytes(header, offset))
}

fn read_u64(header: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(read_bytes(header, offset))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const READ: u32 = 4;
    const TEXT: u64 = KERNEL_IMAGE_BASE;
    const DATA: u64 = KERNEL_IMAGE_BASE + 0x2000;
    const FILE_SIZE: usize = 0x400;

    #[derive(Clone, Copy)]
    struct Header {
        kind: u32,
        flags: u32,
        offset: u64,
        address: u64,
        file_size: u64,
        memory_size: u64,
    }

    const TEXT_HEADER: Header = Header {
        kind: SEGMENT_LOAD,
        flags: READ | FLAG_EXECUTE,
        offset: 0x200,
        address: TEXT,
        file_size: 0x100,
        memory_size: 0x100,
    };
    const DATA_HEADER: Header = Header {
        kind: SEGMENT_LOAD,
        flags: READ | FLAG_WRITE,
        offset: 0x300,
        address: DATA,
        file_size: 0x10,
        memory_size: 0x1800,
    };

    fn build(entry: u64, headers: &[Header]) -> Vec<u8> {
        let mut file = vec![0; FILE_SIZE];
        file[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        file[16..18].copy_from_slice(&TYPE_EXECUTABLE.to_le_bytes());
        file[18..20].copy_from_slice(&MACHINE_X86_64.to_le_bytes());
        file[24..32].copy_from_slice(&entry.to_le_bytes());
        file[32..40].copy_from_slice(&(FILE_HEADER_SIZE as u64).to_le_bytes());
        file[54..56].copy_from_slice(&(PROGRAM_HEADER_SIZE as u16).to_le_bytes());
        file[56..58].copy_from_slice(&(headers.len() as u16).to_le_bytes());
        for (index, header) in headers.iter().enumerate() {
            let at = FILE_HEADER_SIZE + index * PROGRAM_HEADER_SIZE;
            file[at..at + 4].copy_from_slice(&header.kind.to_le_bytes());
            file[at + 4..at + 8].copy_from_slice(&header.flags.to_le_bytes());
            file[at + 8..at + 16].copy_from_slice(&header.offset.to_le_bytes());
            file[at + 16..at + 24].copy_from_slice(&header.address.to_le_bytes());
            file[at + 32..at + 40].copy_from_slice(&header.file_size.to_le_bytes());
            file[at + 40..at + 48].copy_from_slice(&header.memory_size.to_le_bytes());
        }
        file[0x200..0x300].fill(0xcc);
        file[0x300..0x310].fill(0xdd);
        file
    }

    fn parse_error(entry: u64, headers: &[Header]) -> ElfError {
        KernelImage::parse(&build(entry, headers)).unwrap_err()
    }

    #[test]
    fn describes_the_segments_of_a_valid_kernel_in_address_order() {
        let note = Header { kind: 4, address: 3, ..TEXT_HEADER };
        let empty = Header { file_size: 0, memory_size: 0, address: 1, ..TEXT_HEADER };
        let file = build(TEXT + 0x20, &[DATA_HEADER, note, TEXT_HEADER, empty]);
        let image = KernelImage::parse(&file).unwrap();
        assert_eq!(image.entry, TEXT + 0x20);
        assert_eq!(image.address_range(), TEXT..DATA + 0x2000);
        assert_eq!(
            image.segments,
            [
                Segment {
                    virtual_address: TEXT,
                    data: &[0xcc; 0x100],
                    memory_size: 0x100,
                    permissions: Permissions::ReadExecute,
                },
                Segment {
                    virtual_address: DATA,
                    data: &[0xdd; 0x10],
                    memory_size: 0x1800,
                    permissions: Permissions::ReadWrite,
                },
            ]
        );
    }

    #[test]
    fn rejects_foreign_file_headers() {
        let patches: [(usize, u8, ElfError); 8] = [
            (0, b'M', ElfError::Magic(*b"MELF")),
            (4, 1, ElfError::Class(1)),
            (5, 2, ElfError::Endianness(2)),
            (6, 0, ElfError::Version(0)),
            (16, 3, ElfError::Type(3)),
            (18, 0xb7, ElfError::Machine(0xb7)),
            (54, 32, ElfError::ProgramHeaderSize(32)),
            (56, 0, ElfError::NoLoadSegments),
        ];
        for (offset, value, expected) in patches {
            let mut file = build(TEXT, &[TEXT_HEADER]);
            file[offset] = value;
            assert_eq!(KernelImage::parse(&file), Err(expected));
        }
    }

    #[test]
    fn every_truncation_is_an_error() {
        let file = build(TEXT, &[TEXT_HEADER, DATA_HEADER]);
        for length in 0..0x310 {
            assert!(KernelImage::parse(&file[..length]).is_err(), "length {length}");
        }
        assert_eq!(KernelImage::parse(&file[..63]), Err(ElfError::TooShort));
        assert_eq!(KernelImage::parse(&file[..100]), Err(ElfError::ProgramHeadersOutOfBounds));
        assert!(KernelImage::parse(&file[..0x310]).is_ok());
    }

    #[test]
    fn rejects_a_program_header_offset_that_overflows() {
        let mut file = build(TEXT, &[TEXT_HEADER]);
        file[32..40].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(KernelImage::parse(&file), Err(ElfError::ProgramHeadersOutOfBounds));
    }

    #[test]
    fn rejects_segments_with_bad_sizes_or_offsets() {
        let virtual_address = TEXT;
        assert_eq!(
            parse_error(TEXT, &[Header { memory_size: 0xff, ..TEXT_HEADER }]),
            ElfError::FileSizeExceedsMemorySize { virtual_address }
        );
        for offset in [FILE_SIZE as u64 - 0xff, u64::MAX] {
            assert_eq!(
                parse_error(TEXT, &[Header { offset, ..TEXT_HEADER }]),
                ElfError::SegmentDataOutOfBounds { virtual_address }
            );
        }
    }

    #[test]
    fn rejects_segments_at_bad_addresses() {
        let misaligned = TEXT + 0x10;
        assert_eq!(
            parse_error(TEXT, &[Header { address: misaligned, ..TEXT_HEADER }]),
            ElfError::MisalignedSegment { virtual_address: misaligned }
        );
        for (address, memory_size) in
            [(TEXT - PAGE_SIZE, 0x100), (0x40_0000, 0x100), (KERNEL_IMAGE_END, 1), (TEXT, u64::MAX)]
        {
            assert_eq!(
                parse_error(TEXT, &[Header { address, memory_size, file_size: 0, ..TEXT_HEADER }]),
                ElfError::SegmentOutsideImageRange { virtual_address: address }
            );
        }
    }

    #[test]
    fn rejects_writable_code_and_shared_pages() {
        let flags = FLAG_WRITE | FLAG_EXECUTE;
        assert_eq!(
            parse_error(TEXT, &[Header { flags, ..TEXT_HEADER }]),
            ElfError::WritableAndExecutable { virtual_address: TEXT }
        );
        let long_text = Header { memory_size: 0x2001, ..TEXT_HEADER };
        assert_eq!(
            parse_error(TEXT, &[DATA_HEADER, long_text]),
            ElfError::OverlappingSegments { virtual_address: DATA }
        );
    }

    #[test]
    fn rejects_an_entry_outside_file_backed_code() {
        for entry in [0, TEXT - 1, TEXT + 0x100, DATA] {
            assert_eq!(
                parse_error(entry, &[TEXT_HEADER, DATA_HEADER]),
                ElfError::EntryNotExecutable(entry)
            );
        }
        let zero_filled = Header { memory_size: 0x1000, ..TEXT_HEADER };
        assert_eq!(
            parse_error(TEXT + 0x200, &[zero_filled]),
            ElfError::EntryNotExecutable(TEXT + 0x200)
        );
    }
}
