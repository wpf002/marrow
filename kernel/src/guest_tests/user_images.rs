//! Hostile program files, and processes that end in every way without leaving anything behind.

use super::user::{AllFrames, INVALID_OPCODE, Resources, ends_with, run, start};
use crate::process::{self, SpawnError};
use crate::{error, programs};
use abi::ExitStatus;
use abi::layout::{IMAGE_END, IMAGE_START, PAGE_SIZE};
use abi::limits::IMAGE_PAGES;
use alloc::vec::Vec;
use elf::{ElfError, MAX_SEGMENTS};
use usertests::{Kind, Violation, exiter, family, limits};

const SUCCESS: ExitStatus = ExitStatus::Exited(0);
const KERNEL_ADDRESS: u64 = 0xffff_ffff_8000_0000;

const FILE_HEADER_SIZE: usize = 64;
const PROGRAM_HEADER_SIZE: usize = 56;
/// Where the fields lie in the file header.
const ENTRY: usize = 24;
const TABLE_OFFSET: usize = 32;
const TABLE_LENGTH: usize = 56;

/// Fields of the program header with this index. The linker script puts code first, then constants,
/// then data.
struct Header(usize);

impl Header {
    const fn at(&self, offset: usize) -> usize {
        FILE_HEADER_SIZE + self.0 * PROGRAM_HEADER_SIZE + offset
    }
    const fn flags(&self) -> usize {
        self.at(4)
    }
    const fn file_offset(&self) -> usize {
        self.at(8)
    }
    const fn address(&self) -> usize {
        self.at(16)
    }
    const fn file_size(&self) -> usize {
        self.at(32)
    }
    const fn memory_size(&self) -> usize {
        self.at(40)
    }
}

const CODE: Header = Header(0);
const CONSTANTS: Header = Header(1);
const DATA: Header = Header(2);

struct Hostile {
    offset: usize,
    value: u64,
    /// Bytes of `value` that count.
    width: usize,
    error: SpawnError,
}

const fn patch(offset: usize, width: usize, value: u64, error: ElfError) -> Hostile {
    Hostile { offset, value, width, error: SpawnError::Executable(error) }
}

fn hostile_files(data_address: u64) -> [Hostile; 25] {
    const LAST_PAGE: u64 = 0xffff_ffff_ffff_f000;
    let code_address = IMAGE_START;
    let outside = |virtual_address| ElfError::SegmentOutsideAllowedRange { virtual_address };
    let move_data = |address: u64| patch(DATA.address(), 8, address, outside(address));
    let resize_data = |size, error| patch(DATA.memory_size(), 8, size, error);
    [
        patch(0, 1, 0, ElfError::Magic(*b"\0ELF")),
        patch(4, 1, 1, ElfError::Class(1)),
        patch(5, 1, 2, ElfError::Endianness(2)),
        patch(16, 2, 3, ElfError::Type(3)),
        patch(18, 2, 3, ElfError::Machine(3)),
        patch(54, 2, 0, ElfError::ProgramHeaderSize(0)),
        patch(TABLE_LENGTH, 2, 0, ElfError::NoLoadSegments),
        patch(TABLE_LENGTH, 2, 0xffff, ElfError::ProgramHeadersOutOfBounds),
        patch(TABLE_OFFSET, 8, u64::MAX, ElfError::ProgramHeadersOutOfBounds),
        patch(
            CODE.flags(),
            4,
            7,
            ElfError::WritableAndExecutable { virtual_address: code_address },
        ),
        patch(
            DATA.flags(),
            4,
            7,
            ElfError::WritableAndExecutable { virtual_address: data_address },
        ),
        move_data(KERNEL_ADDRESS),
        move_data(0xffff_8000_0000_0000),
        move_data(IMAGE_START - PAGE_SIZE),
        move_data(0),
        move_data(IMAGE_END),
        move_data(LAST_PAGE),
        patch(
            DATA.address(),
            8,
            data_address + 8,
            ElfError::MisalignedSegment { virtual_address: data_address + 8 },
        ),
        patch(
            DATA.address(),
            8,
            code_address,
            ElfError::OverlappingSegments { virtual_address: code_address },
        ),
        resize_data(u64::MAX, outside(data_address)),
        resize_data(IMAGE_END - data_address + 1, outside(data_address)),
        resize_data(0, ElfError::FileSizeExceedsMemorySize { virtual_address: data_address }),
        patch(
            DATA.file_offset(),
            8,
            u64::MAX,
            ElfError::SegmentDataOutOfBounds { virtual_address: data_address },
        ),
        patch(ENTRY, 8, data_address, ElfError::EntryNotExecutable(data_address)),
        Hostile {
            offset: DATA.memory_size(),
            value: IMAGE_PAGES * PAGE_SIZE,
            width: 8,
            error: SpawnError::TooManyPages,
        },
    ]
}

fn read_field(file: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(core::array::from_fn(|index| file[offset + index]))
}

fn is_refused(file: &[u8], expected: SpawnError, what: core::fmt::Arguments) -> bool {
    let before = Resources::now();
    let result = process::spawn_image("hostile", file, 0);
    if result != Err(expected) {
        error!("user-elf: {what} gives {result:?}, not {expected:?}");
    }
    result == Err(expected) && before.are_back("a refused file")
}

pub fn hostile_images() -> bool {
    let Some(program) = programs::find("hello") else {
        error!("user-elf: there is no hello");
        return false;
    };
    let intact = program.file;
    let run_intact =
        || process::spawn_image("intact", intact, 0).is_ok_and(|child| ends_with(child, SUCCESS));
    // Changes made before a copy of the file is loaded must not stay in the original.
    run_intact()
        && refuse_patched(intact)
        && refuse_truncated(intact)
        && refuse_many_segments(intact)
        && fill_all_segments(intact)
        && run_intact()
}

fn refuse_patched(intact: &[u8]) -> bool {
    let data_address = read_field(intact, DATA.address());
    hostile_files(data_address).into_iter().enumerate().all(|(index, hostile)| {
        let Hostile { offset, value, width, error } = hostile;
        let mut file = intact.to_vec();
        file[offset..offset + width].copy_from_slice(&value.to_le_bytes()[..width]);
        is_refused(&file, error, format_args!("change {index} at {offset}"))
    })
}

fn refuse_truncated(intact: &[u8]) -> bool {
    let table_end = Header(3).at(0);
    let end_of = |header: &Header| {
        let end = read_field(intact, header.file_offset()) + read_field(intact, header.file_size());
        (end as usize, read_field(intact, header.address()))
    };
    let lengths = [
        (0, ElfError::TooShort),
        (FILE_HEADER_SIZE - 1, ElfError::TooShort),
        (FILE_HEADER_SIZE, ElfError::ProgramHeadersOutOfBounds),
        (table_end - 1, ElfError::ProgramHeadersOutOfBounds),
    ];
    let segments = [&CODE, &CONSTANTS, &DATA].map(|header| {
        let (end, virtual_address) = end_of(header);
        (end - 1, ElfError::SegmentDataOutOfBounds { virtual_address })
    });
    lengths.into_iter().chain(segments).all(|(length, error)| {
        let what = format_args!("a file of {length} bytes");
        is_refused(&intact[..length], SpawnError::Executable(error), what)
    })
}

/// A copy of the file with a new table at its end, which has `count` segments: the original ones
/// and empty pages above them.
fn with_segments(intact: &[u8], count: usize) -> Vec<u8> {
    let table = &intact[FILE_HEADER_SIZE..Header(3).at(0)];
    let mut file = intact.to_vec();
    file[TABLE_OFFSET..][..8].copy_from_slice(&(intact.len() as u64).to_le_bytes());
    file[TABLE_LENGTH..][..2].copy_from_slice(&(count as u16).to_le_bytes());
    file.extend_from_slice(table);
    for index in 3..count {
        let start = file.len();
        file.extend_from_slice(&table[2 * PROGRAM_HEADER_SIZE..]);
        let address = IMAGE_START + 0x10_0000 + index as u64 * PAGE_SIZE;
        for (offset, value) in [(16, address), (32, 0), (40, 1)] {
            file[start + offset..][..8].copy_from_slice(&value.to_le_bytes());
        }
    }
    file
}

fn refuse_many_segments(intact: &[u8]) -> bool {
    let file = with_segments(intact, MAX_SEGMENTS + 1);
    let expected = SpawnError::Executable(ElfError::TooManySegments);
    is_refused(&file, expected, format_args!("one segment too many"))
}

/// Shows that the file above is refused for the number of its segments alone.
fn fill_all_segments(intact: &[u8]) -> bool {
    let file = with_segments(intact, MAX_SEGMENTS);
    process::spawn_image("segments", &file, 0).is_ok_and(|child| ends_with(child, SUCCESS))
}

const ROUNDS: usize = 12;

pub fn leaks() -> bool {
    // The first round creates tables that the kernel keeps.
    if !end_in_every_way() || !leave_children() {
        return false;
    }
    let before = Resources::now();
    (0..ROUNDS).all(|_| end_in_every_way() && before.are_back("processes that ended"))
        && (0..ROUNDS).all(|_| leave_children())
        && before.come_back("processes without a parent")
        // Memory runs out at every step of a start.
        && AllFrames::take().release_until_start()
        && before.are_back("failed starts")
        && end_in_every_way()
}

fn end_in_every_way() -> bool {
    let violate = |violation: Violation| {
        let vector = violation.fault(false).vector;
        run("violator", violation.to_argument(), ExitStatus::Killed { vector })
    };
    let violations = [
        Kind::OverflowStack,
        Kind::ExecuteMappedPage,
        Kind::Halt,
        Kind::UndefinedInstruction,
        Kind::RaiseX87Error,
        Kind::PushOutsideAddressSpace,
    ];
    run("exiter", exiter::argument(0, -3), ExitStatus::Exited(-3))
        && run("limits", limits::LEAVE_MEMORY, SUCCESS)
        && violations.into_iter().all(|kind| violate(Violation::Kind(kind)))
        && process::spawn("nothing", 0) == Err(SpawnError::NoSuchProgram)
}

/// Every kind of parent that doesn't wait.
fn leave_children() -> bool {
    let leave = |argument| {
        start("family", argument)
            .is_some_and(|parent| ends_with(parent, ExitStatus::Exited(parent.get() as i32)))
    };
    leave(family::LEAVE_RUNNING_CHILDREN)
        && leave(family::LEAVE_ENDED_CHILDREN)
        && leave(family::LEAVE_GRANDCHILDREN)
        && run("family", family::DIE_WITH_CHILDREN, INVALID_OPCODE)
}
