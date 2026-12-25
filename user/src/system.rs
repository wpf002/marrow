//! The kernel calls.

use abi::{Call, Error, ExitStatus, RawExitStatus};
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
pub(crate) unsafe fn call<const COUNT: usize>(
    call: Call,
    arguments: [u64; COUNT],
) -> Result<u64, Error> {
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
