//! What runs around a program's main function.

use crate::arguments::Arguments;
use crate::output::{Output, OutputFailed};
use crate::streams::{Stream, find_streams, standard, write_error};
use crate::{allocator, error_line, filesystem, message, system};
use abi::{Error, layout, limits};
use core::panic::PanicInfo;

/// How a program ends after a panic.
pub const PANIC_EXIT_CODE: i32 = 101;
const FAILURE: i32 = 1;
const WRONG_USE: i32 = 2;

/// The main function of a program that people start. The number is its status.
pub type Main = fn(&Arguments, &mut Output) -> Result<u8, OutputFailed>;

/// The part of the entry point of [`entry_point!`](crate::entry_point) that needs no assembly.
pub fn run(main: fn(u64) -> i32, argument: u64) -> ! {
    system::exit(main(argument))
}

/// The part of the entry point of [`program!`](crate::program) that needs no assembly.
pub fn run_program(main: Main, block: u64, length: u64) -> ! {
    find_streams();
    let Some(arguments) = argument_block(block, length).and_then(Arguments::parse) else {
        error_line!("this program can't be started without a list of arguments");
        system::exit(WRONG_USE)
    };
    filesystem::start_in(arguments.current_directory);
    let mut output = Output::standard();
    let status = main(&arguments, &mut output);
    match (output.finish(), status) {
        (Ok(()), Ok(status)) => system::exit(status.into()),
        // Whoever read the output has seen enough.
        (Err(Error::BrokenPipe), _) => {}
        (Err(error), _) => {
            error_line!("{}: standard output: {}", arguments.name, message::describe(error));
        }
        (Ok(()), Err(OutputFailed)) => {}
    }
    system::exit(FAILURE)
}

fn argument_block(address: u64, length: u64) -> Option<&'static [u8]> {
    if address != layout::ARGUMENTS_START || length > limits::ARGUMENT_BYTES as u64 {
        return None;
    }
    let start = core::ptr::with_exposed_provenance(address as usize);
    // SAFETY: the kernel has mapped this many bytes there. Nothing in the runtime writes to them.
    Some(unsafe { core::slice::from_raw_parts(start, length as usize) })
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    // The allocator returns null, so what asked for the memory ends up here.
    let is_out_of_memory = allocator::has_failed()
        && info.location().is_some_and(|at| at.file().ends_with(ALLOCATION_ERROR_FILE));
    if is_out_of_memory {
        report(format_args!("out of memory"));
        system::exit(FAILURE)
    }
    match info.location() {
        Some(at) => {
            report(format_args!("panic at {}:{}: {}", at.file(), at.line(), info.message()));
        }
        None => report(format_args!("panic: {}", info.message())),
    }
    system::exit(PANIC_EXIT_CODE)
}

/// Where the standard library gives up after an allocation has failed.
const ALLOCATION_ERROR_FILE: &str = "alloc/src/alloc.rs";

/// Programs that were started without standard streams use the kernel log.
fn report(text: core::fmt::Arguments) {
    if standard(Stream::Error).is_none() || write_error(format_args!("{text}\n")).is_err() {
        crate::log!("{text}");
    }
}
