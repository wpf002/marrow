//! The runtime of user programs: entry point, panic handler and kernel calls.
//!
//! A program is a file in `src/bin`. On the host only a `main` that refuses to run is left of it.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod arguments;
pub mod message;
pub mod network;
pub mod path;
#[cfg(feature = "test-programs")]
pub mod random;
pub mod text;

#[cfg(target_os = "none")]
mod allocator;

#[cfg(target_os = "none")]
pub mod channel;
#[cfg(all(target_os = "none", feature = "test-programs"))]
pub mod cpu_state;
#[cfg(target_os = "none")]
pub mod display;
#[cfg(target_os = "none")]
pub mod files;
#[cfg(target_os = "none")]
pub mod filesystem;
#[cfg(target_os = "none")]
pub mod input;
#[cfg(target_os = "none")]
pub mod output;
#[cfg(target_os = "none")]
pub mod poll;
#[cfg(target_os = "none")]
pub mod process;
#[cfg(target_os = "none")]
mod runtime;
#[cfg(target_os = "none")]
pub mod shared_memory;
#[cfg(target_os = "none")]
mod single;
#[cfg(target_os = "none")]
pub mod streams;
#[cfg(target_os = "none")]
pub mod system;
#[cfg(target_os = "none")]
pub mod terminal;
#[cfg(all(target_os = "none", feature = "test-programs"))]
pub mod testing;

#[cfg(target_os = "none")]
pub use runtime::{Main, PANIC_EXIT_CODE, run, run_program};

/// Makes `$main`, a `fn(u64) -> i32`, the start of the program. It gets the argument of the spawn,
/// and its result is the exit code.
#[macro_export]
macro_rules! entry_point {
    ($main:path) => {
        // SAFETY: no other symbol in the program is called `_start`; the linker script names it as
        // the entry point.
        #[unsafe(no_mangle)]
        #[unsafe(naked)]
        extern "sysv64" fn _start(argument: u64) -> ! {
            extern "sysv64" fn start(argument: u64) -> ! {
                $crate::run($main, argument)
            }
            // The kernel leaves the stack aligned to 16 bytes and `argument` in the register of the
            // first parameter. A null frame pointer ends the chain that a stack walk follows.
            core::arch::naked_asm!("xor ebp, ebp", "call {start}", "ud2", start = sym start)
        }
    };
}

/// Makes `$main`, a [`Main`], the start of a program that takes arguments.
#[macro_export]
macro_rules! program {
    ($main:path) => {
        // SAFETY: as for `entry_point!`.
        #[unsafe(no_mangle)]
        #[unsafe(naked)]
        extern "sysv64" fn _start(block: u64, length: u64) -> ! {
            extern "sysv64" fn start(block: u64, length: u64) -> ! {
                $crate::run_program($main, block, length)
            }
            // The kernel leaves both parameters in their registers and the stack aligned.
            core::arch::naked_asm!("xor ebp, ebp", "call {start}", "ud2", start = sym start)
        }
    };
}

/// Logs one formatted line. The part past the kernel's limit is cut off.
#[macro_export]
macro_rules! log {
    ($($argument:tt)*) => {
        $crate::system::log($crate::text::Line::format(format_args!($($argument)*)).as_bytes())
    };
}

/// Gives a program a `main` on the host, where it is only built to be checked.
#[macro_export]
macro_rules! host_main {
    () => {
        #[cfg(not(target_os = "none"))]
        fn main() -> std::process::ExitCode {
            eprintln!("build with --target x86_64-unknown-none and start it from MarrowOS");
            std::process::ExitCode::FAILURE
        }
    };
}
