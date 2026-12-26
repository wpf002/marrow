//! The kernel calls.

use abi::limits::RANDOM_BYTES;
use abi::{
    Call, Error, ExitStatus, RawExitStatus, RawPair, RawPipe, RawProcessEntry, RawStartRequest,
};
use core::arch::asm;
use core::time::Duration;

/// Enters the kernel with exactly these registers and returns `rax`.
///
/// # Safety
/// If the call makes the kernel write to memory or unmap it, nothing else may use that memory.
pub unsafe fn syscall(number: u64, arguments: [u64; 6]) -> u64 {
    let [first, second, third, fourth, fifth, sixth] = arguments;
    let result;
    // SAFETY: the kernel changes only `rax`, `rcx` and `r11`, and memory only as the caller allows.
    unsafe {
        asm!("syscall",
            inlateout("rax") number => result,
            in("rdi") first, in("rsi") second, in("rdx") third,
            in("r10") fourth, in("r8") fifth, in("r9") sixth,
            lateout("rcx") _, lateout("r11") _,
            options(nostack));
    }
    result
}

/// Makes a call with up to four arguments, which is the most that any takes.
///
/// # Safety
/// As for [`syscall`].
pub unsafe fn call<const COUNT: usize>(call: Call, arguments: [u64; COUNT]) -> Result<u64, Error> {
    const { assert!(COUNT <= 4) };
    let mut registers = [0; 6];
    registers[..COUNT].copy_from_slice(&arguments);
    // SAFETY: the caller promises the same.
    let result = unsafe { syscall(call as u64, registers) };
    match abi::decode_result(result) {
        Some(result) => result,
        None => panic!("{call:?} returned {result:#x}, which is no known error"),
    }
}

pub fn exit(code: i32) -> ! {
    // SAFETY: nothing of the process is left to use its memory.
    let result = unsafe { call(Call::Exit, [code as u32 as u64, 0, 0]) };
    panic!("exit returned {result:?}")
}

/// Writes one line to the kernel log. It can only fail if `text` is longer than
/// [`abi::limits::LOG_BYTES`].
pub fn try_log(text: &[u8]) -> Result<(), Error> {
    // SAFETY: the kernel only reads the text.
    unsafe { call(Call::Log, [text.as_ptr() as u64, text.len() as u64, 0]) }.map(drop)
}

/// Like [`try_log`], but ends the process if the kernel refuses the text.
pub fn log(text: &[u8]) {
    if let Err(error) = try_log(text) {
        // A panic would try to log its message as well.
        exit(error as i32)
    }
}

/// Lets others run first.
pub fn yield_now() {
    // SAFETY: the call uses no memory.
    let result = unsafe { call(Call::Yield, [0; 3]) };
    result.expect("yielding can't fail");
}

/// Waits at least that long.
pub fn sleep(duration: Duration) {
    let nanoseconds = u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
    // SAFETY: the call uses no memory.
    let result = unsafe { call(Call::Sleep, [nanoseconds, 0, 0]) };
    result.expect("sleeping can't fail");
}

pub fn process_id() -> u64 {
    // SAFETY: the call uses no memory.
    let result = unsafe { call(Call::ProcessId, [0; 3]) };
    result.expect("a process always has an id")
}

/// The time since the kernel started its clock.
pub fn clock() -> Duration {
    // SAFETY: the call uses no memory.
    let result = unsafe { call(Call::Clock, [0; 3]) };
    Duration::from_nanos(result.expect("the clock always runs"))
}

/// Returns the address of new zeroed memory of at least that length.
pub fn map(byte_length: u64) -> Result<*mut u8, Error> {
    // SAFETY: the kernel only maps pages that weren't in use.
    let address = unsafe { call(Call::Map, [byte_length, 0, 0]) }?;
    Ok(core::ptr::with_exposed_provenance_mut(address as usize))
}

/// Gives back whole pages from [`map`].
///
/// # Safety
/// Nothing may use those pages afterwards.
pub unsafe fn unmap(address: *mut u8, byte_length: u64) -> Result<(), Error> {
    // SAFETY: the caller guarantees that the memory is no longer in use.
    unsafe { call(Call::Unmap, [address.expose_provenance() as u64, byte_length, 0]) }.map(drop)
}

/// Starts a program as a child of this one and returns its process id.
pub fn spawn(program: &str, argument: u64) -> Result<u64, Error> {
    // SAFETY: the kernel only reads the name.
    unsafe { call(Call::Spawn, [program.as_ptr() as u64, program.len() as u64, argument]) }
}

/// Starts the program in a file as a child of this one and returns its process id.
pub fn spawn_file(path: &str, argument: u64) -> Result<u64, Error> {
    // SAFETY: the kernel only reads the path.
    unsafe { call(Call::SpawnFile, [path.as_ptr() as u64, path.len() as u64, argument]) }
}

/// Waits until a child has ended. Each child can be waited for once.
pub fn wait(child: u64) -> Result<ExitStatus, Error> {
    let mut raw = RawExitStatus::default();
    // SAFETY: the kernel writes only to `raw`, which is borrowed for this alone.
    unsafe { call(Call::Wait, [child, &raw mut raw as u64, 0]) }?;
    Ok(raw.try_into().expect("the kernel writes only valid statuses"))
}

/// Starts a program as a child of this one and returns its process id.
///
/// # Safety
/// The path and the arguments that the request names must be readable memory.
pub unsafe fn start(request: &RawStartRequest) -> Result<u64, Error> {
    // SAFETY: the kernel only reads the request and what it names.
    unsafe { call(Call::Start, [&raw const *request as u64]) }
}

/// How long a wait can take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitLimit {
    Forever,
    /// Zero only looks whether one has ended.
    AtMost(Duration),
}

impl WaitLimit {
    /// As the calls take it.
    pub fn nanoseconds(self) -> u64 {
        match self {
            Self::Forever => u64::MAX,
            // `u64::MAX` would mean no limit.
            Self::AtMost(limit) => u64::try_from(limit.as_nanos())
                .map_or(u64::MAX - 1, |nanoseconds| nanoseconds.min(u64::MAX - 1)),
        }
    }
}

/// Waits until any child has ended, and returns its process id and how it ended. `None` if none did
/// in that time.
pub fn wait_any(limit: WaitLimit) -> Result<Option<(u64, ExitStatus)>, Error> {
    let mut raw = RawExitStatus::default();
    // SAFETY: the kernel writes only to `raw`, which is borrowed for this alone.
    let child = unsafe { call(Call::WaitAny, [&raw mut raw as u64, limit.nanoseconds()]) }?;
    if child == 0 {
        return Ok(None);
    }
    Ok(Some((child, raw.try_into().expect("the kernel writes only valid statuses"))))
}

/// Ends another process, or this one.
pub fn terminate(process: u64) -> Result<(), Error> {
    // SAFETY: the call uses no memory.
    unsafe { call(Call::Terminate, [process]) }.map(drop)
}

/// Makes a pipe and returns the descriptors of its ends.
pub fn pipe() -> Result<RawPipe, Error> {
    let mut ends = RawPipe::default();
    // SAFETY: the kernel writes only to `ends`, which is borrowed for this alone.
    unsafe { call(Call::Pipe, [&raw mut ends as u64]) }?;
    Ok(ends)
}

/// Reads from a terminal, where the user can bring back earlier lines that were read this way.
/// Returns the number of bytes, which is zero at the end of the input.
pub fn read_line(descriptor: u32, buffer: &mut [u8]) -> Result<usize, Error> {
    let (address, length) = (buffer.as_mut_ptr() as u64, buffer.len() as u64);
    // SAFETY: the kernel writes only to the buffer, which is borrowed for this alone.
    let count = unsafe { call(Call::ReadLine, [descriptor.into(), address, length]) }?;
    Ok(count as usize)
}

/// The process with the lowest id above `process`.
pub fn next_process(process: u64) -> Result<Option<RawProcessEntry>, Error> {
    let mut entry = RawProcessEntry::EMPTY;
    // SAFETY: the kernel writes only to `entry`, which is borrowed for this alone.
    let count = unsafe { call(Call::NextProcess, [process, &raw mut entry as u64]) }?;
    Ok((count != 0).then_some(entry))
}

/// The user that this program runs as, and the one who started it.
pub fn user_id() -> (u32, u32) {
    // SAFETY: the call touches no memory.
    let users = unsafe { call(Call::UserId, []) }.expect("every process has a user");
    (users as u32, (users >> u32::BITS) as u32)
}

/// Fills any number of bytes with numbers that nobody can guess.
pub fn random(bytes: &mut [u8]) -> Result<(), Error> {
    bytes.chunks_mut(RANDOM_BYTES).try_for_each(|part| {
        // SAFETY: the kernel writes only to `part`, which is borrowed for this alone.
        unsafe { call(Call::Random, [part.as_mut_ptr() as u64, part.len() as u64]) }.map(drop)
    })
}

/// Makes a call that writes a [`RawPair`] to the address after the other arguments.
pub(crate) fn make_pair(make: impl FnOnce(u64) -> Result<u64, Error>) -> Result<RawPair, Error> {
    let mut bytes = [0; size_of::<RawPair>()];
    make(bytes.as_mut_ptr() as u64)?;
    Ok(RawPair::from_bytes(bytes))
}
