//! The shell: its language, and on MarrowOS how it runs commands.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod expansion;
pub mod grammar;
pub mod invocation;
pub mod lexer;
pub mod parser;
pub mod syntax_error;

#[cfg(target_os = "none")]
mod execution;
#[cfg(target_os = "none")]
mod source;
#[cfg(target_os = "none")]
mod stages;
#[cfg(test)]
mod tests;

#[cfg(target_os = "none")]
pub use execution::main;
