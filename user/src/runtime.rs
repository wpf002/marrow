//! What runs around a program's main function.

use crate::system;
use core::panic::PanicInfo;

/// How a program ends after a panic.
pub const PANIC_EXIT_CODE: i32 = 101;

/// The part of the entry point that needs no assembly.
pub fn run(main: fn(u64) -> i32, argument: u64) -> ! {
    system::exit(main(argument))
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    match info.location() {
        Some(at) => {
            crate::log!("panic at {}:{}: {}", at.file(), at.line(), info.message());
        }
        None => crate::log!("panic: {}", info.message()),
    }
    system::exit(PANIC_EXIT_CODE)
}
