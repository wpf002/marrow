//! Hostile arguments for the calls that deal with processes, pipes and terminals.

use crate::program::{NONE, SUCCESS, command, expect_end, start};
use abi::layout::{IMAGE_START, PAGE_SIZE, STACK_TOP, USER_END};
use abi::limits::{ARGUMENT_BYTES, PATH_BYTES};
use abi::{
    Call, Error, ExitStatus, RawExitStatus, RawPipe, RawProcessEntry, RawStartRequest, SAME_USER,
};
use alloc::format;
use alloc::vec;
use alloc::vec::Vec;
use user::process::{Group, Pipe, terminate};
use user::system::{self, call};
use usertests::processes::FILE;

/// None of these can hold anything of a program.
pub const BAD_ADDRESSES: [u64; 10] = [
    0,
    PAGE_SIZE - 1,
    USER_END - 1,
    USER_END,
    1 << 47,
    0xffff_8000_0000_0000,
    0xffff_8000_0010_0000,
    0xffff_ffff_8000_0000,
    u64::MAX - 7,
    u64::MAX,
];

/// Mapped memory with a hole of one page in the middle.
pub struct Hole {
    pub start: u64,
}

impl Hole {
    const PAGES: u64 = 11;
    const HOLE: u64 = 5;

    pub fn new() -> Self {
        let start = system::map(Self::PAGES * PAGE_SIZE).expect("there is memory") as u64;
        // SAFETY: nothing uses the new memory yet.
        unsafe { call(Call::Unmap, [start + Self::HOLE * PAGE_SIZE, PAGE_SIZE]) }
            .expect("it is mapped");
        Self { start }
    }

    /// The first address that isn't mapped.
    pub fn address(&self) -> u64 {
        self.start + Self::HOLE * PAGE_SIZE
    }
}

pub fn run() {
    let hole = Hole::new();
    requests_must_be_readable(&hole);
    paths_and_blocks_must_be_readable(&hole);
    fields_are_checked();
    results_need_writable_memory(&hole);
    pipes_check_the_whole_buffer(&hole);
    the_kernel_keeps_secrets();
    // Nothing above has started or left anything.
    assert_eq!(user::process::list().count(), 1);
    expect_end(start(&["exit", "0"], [NONE; 3]), SUCCESS);
}

fn start_at(address: u64) -> Result<u64, Error> {
    // SAFETY: the kernel only reads requests.
    unsafe { call(Call::Start, [address]) }
}

/// One that works, for what lives as long as the program.
fn good_request() -> RawStartRequest {
    static BLOCK: &[u8] = b"/\0actor\0exit\x000\0";
    RawStartRequest {
        path: FILE.as_ptr() as u64,
        path_length: FILE.len() as u64,
        arguments: BLOCK.as_ptr() as u64,
        arguments_length: BLOCK.len() as u64,
        descriptors: [NONE; 3],
        flags: 0,
        group: RawStartRequest::SAME_GROUP,
        session: RawStartRequest::SAME_SESSION,
        user: SAME_USER,
        reserved: 0,
    }
}

fn start_with(change: impl FnOnce(&mut RawStartRequest)) -> Result<u64, Error> {
    let mut request = good_request();
    change(&mut request);
    start_at(&raw const request as u64)
}

fn requests_must_be_readable(hole: &Hole) {
    let size = size_of::<RawStartRequest>() as u64;
    for address in BAD_ADDRESSES {
        assert_eq!(start_at(address), Err(Error::BadAddress), "{address:#x}");
    }
    for distance in [1, 8, size - 1] {
        assert_eq!(start_at(hole.address() - distance), Err(Error::BadAddress));
        assert_eq!(start_at(hole.address() + PAGE_SIZE - distance), Err(Error::BadAddress));
    }
    // It needs no alignment, and may lie across pages or end just before the hole.
    for address in [hole.start + 1, hole.start + PAGE_SIZE - 13, hole.address() - size] {
        // SAFETY: the memory is mapped and used for nothing else.
        unsafe { (address as *mut RawStartRequest).write_unaligned(good_request()) };
        expect_end(start_at(address).expect("the request is good"), SUCCESS);
    }
}

fn paths_and_blocks_must_be_readable(hole: &Hole) {
    for address in BAD_ADDRESSES.into_iter().chain([hole.address() - 1, hole.address()]) {
        assert_eq!(start_with(|request| request.path = address), Err(Error::BadAddress));
        assert_eq!(start_with(|request| request.arguments = address), Err(Error::BadAddress));
    }
    // The length counts, and also what lies on the other side of the hole.
    let across = start_with(|request| {
        request.arguments = hole.start;
        request.arguments_length = ARGUMENT_BYTES as u64;
    });
    assert_eq!(across, Err(Error::BadAddress));
    for length in [PATH_BYTES as u64 + 1, 1 << 32, 1 << 63, u64::MAX] {
        assert_eq!(start_with(|request| request.path_length = length), Err(Error::TooLong));
    }
    for length in [ARGUMENT_BYTES as u64 + 1, 1 << 32, 1 << 63, u64::MAX] {
        assert_eq!(start_with(|request| request.arguments_length = length), Err(Error::TooLong));
    }
    let empty = start_with(|request| request.arguments_length = 0);
    assert_eq!(empty, Err(Error::InvalidArgument));
    assert_eq!(start_with(|request| request.path_length = 0), Err(Error::BadPath));
}

fn fields_are_checked() {
    for flags in [2, 3, 1 << 31, u32::MAX] {
        assert_eq!(start_with(|request| request.flags = flags), Err(Error::InvalidArgument));
    }
    assert_eq!(start_with(|request| request.flags = 1), Err(Error::NotTerminal));
    for descriptor in [0, 31, 32, 1 << 31, NONE - 1] {
        for place in 0..3 {
            let result = start_with(|request| request.descriptors[place] = descriptor);
            assert_eq!(result, Err(Error::BadDescriptor), "{descriptor}");
        }
    }
    let child = start(&["sleep"], [NONE; 3]);
    let own = system::process_id();
    // Only a group that a child of the caller is in.
    for group in [own + 1000, 1 << 63, u64::MAX - 1, child] {
        assert_eq!(start_with(|request| request.group = group), Err(Error::NotPermitted));
    }
    let leader = command(&["sleep"], [NONE; 3]).group(Group::New).start().expect("it can start");
    let member = start_with(|request| request.group = leader).expect("the group is a child's");
    expect_end(member, SUCCESS);
    for child in [child, leader] {
        terminate(child).expect("it is a child");
        expect_end(child, ExitStatus::Terminated);
    }
    assert_eq!(start_with(|request| request.group = leader), Err(Error::NotPermitted));
}

fn results_need_writable_memory(hole: &Hole) {
    let child = start(&["exit", "5"], [NONE; 3]);
    let sizes: [(Call, u64, usize); 4] = [
        (Call::Wait, child, size_of::<RawExitStatus>()),
        (Call::WaitAny, u64::MAX, size_of::<RawExitStatus>()),
        (Call::Pipe, 0, size_of::<RawPipe>()),
        (Call::NextProcess, 0, size_of::<RawProcessEntry>()),
    ];
    for (which, value, size) in sizes {
        let write_to = |address: u64| {
            let arguments = match which {
                Call::Wait | Call::NextProcess => [value, address],
                _ => [address, value],
            };
            // SAFETY: the kernel must refuse all of the addresses.
            unsafe { call(which, arguments) }
        };
        // The code of the program can be read, but not written.
        let read_only = [IMAGE_START, STACK_TOP - 1, hole.address() - 1];
        for address in BAD_ADDRESSES.into_iter().chain(read_only) {
            assert_eq!(write_to(address), Err(Error::BadAddress), "{which:?} to {address:#x}");
        }
        assert_eq!(write_to(hole.address() - size as u64 + 1), Err(Error::BadAddress));
    }
    // Neither has given up the child, and no pipe was made.
    expect_end(child, ExitStatus::Exited(5));
    assert_eq!(Pipe::new().expect("a pipe is free").reader.descriptor(), 0);
}

fn pipes_check_the_whole_buffer(hole: &Hole) {
    let pipe = Pipe::new().expect("a pipe is free");
    pipe.writer.write_all(b"kept").expect("there is room");
    let transfer = |which: Call, address: u64, length: u64| {
        let end = if which == Call::Read { &pipe.reader } else { &pipe.writer };
        // SAFETY: the kernel must refuse the buffer.
        unsafe { call(which, [end.descriptor(), address, length]) }
    };
    for which in [Call::Read, Call::Write] {
        // The part before the hole would be enough for all that is there.
        assert_eq!(transfer(which, hole.start, 6 * PAGE_SIZE), Err(Error::BadAddress));
        assert_eq!(transfer(which, hole.start, u64::MAX), Err(Error::BadAddress));
        for address in BAD_ADDRESSES {
            assert_eq!(transfer(which, address, 100), Err(Error::BadAddress));
        }
    }
    assert_eq!(transfer(Call::Read, IMAGE_START, 4), Err(Error::BadAddress));
    let mut text = [0; 10];
    assert_eq!(pipe.reader.read(&mut text), Ok(4));
    assert_eq!(&text[..4], b"kept");
    for number in [32, 1 << 32, u64::MAX] {
        // SAFETY: no such descriptor exists, so nothing is read or written.
        let results = [Call::Read, Call::Write, Call::ReadLine, Call::Close]
            .map(|which| unsafe { call(which, [number, text.as_mut_ptr() as u64, 1]) });
        assert_eq!(results, [Err(Error::BadDescriptor); 4]);
    }
    let not_terminal = system::read_line(pipe.reader.descriptor() as u32, &mut text);
    assert_eq!(not_terminal, Err(Error::NotTerminal));
}

/// The kernel copies for a child only what its parent can read, and new memory is empty.
fn the_kernel_keeps_secrets() {
    const SECRET: u64 = 0x5ec2_e75e_c2e7_0001;
    let secret: Vec<u64> = vec![SECRET; 512];
    // The same address in another process is that one's memory, or nothing.
    let pipe = Pipe::new().expect("a pipe is free");
    let address = format!("{}", secret.as_ptr() as u64);
    let child = start(&["show", &address], [NONE, pipe.writer.descriptor() as u32, NONE]);
    drop(pipe.writer);
    let mut found = vec![0; 8192];
    let count = pipe.reader.read_all(&mut found).expect("the pipe can be read");
    let ended = user::process::wait(child).expect("it is a child");
    let bytes = SECRET.to_le_bytes();
    assert!(!found[..count].windows(bytes.len()).any(|part| part == bytes), "{ended:?}");
    let bad_address = crate::program::failed_with(Error::BadAddress);
    assert!([SUCCESS, bad_address].contains(&ended), "{ended:?}");
    assert!(secret.iter().all(|&word| word == SECRET));
}
