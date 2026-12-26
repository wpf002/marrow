//! What people read when something fails.

use abi::{Error, ExitStatus};
use core::fmt;

pub fn describe(error: Error) -> &'static str {
    match error {
        Error::UnknownCall => "the kernel doesn't have this call",
        Error::BadAddress => "bad address",
        Error::InvalidArgument => "invalid argument",
        Error::TooLong => "too long",
        Error::NoSuchProgram => "no such program",
        Error::NoSuchChild => "no such child process",
        Error::LimitReached => "too many processes, open files, pipes or sockets",
        Error::OutOfMemory => "out of memory",
        Error::BadExecutable => "not a program",
        Error::BadDescriptor => "not open for this",
        Error::NotFound => "not found",
        Error::AlreadyExists => "already exists",
        Error::NotDirectory => "not a directory",
        Error::IsDirectory => "is a directory",
        Error::DirectoryNotEmpty => "directory not empty",
        Error::BadPath => "invalid path",
        Error::NoSpace => "no space left",
        Error::FileTooLarge => "file too large",
        Error::Busy => "in use",
        Error::WouldBlock => "not possible without a wait",
        Error::ReadOnly => "read-only filesystem",
        Error::DiskFailed => "the disk failed",
        Error::WritesLost => "the disk may have lost changes",
        Error::Corrupted => "the disk holds damaged data",
        Error::NoFilesystem => "no filesystem",
        Error::NotPermitted => "not permitted",
        Error::NoSuchProcess => "no such process",
        Error::BrokenPipe => "nobody reads the pipe",
        Error::Interrupted => "interrupted",
        Error::NotTerminal => "not a terminal",
        Error::NotSeekable => "has no position",
        Error::NoNetwork => "no network",
        Error::Unreachable => "can't be reached",
        Error::ConnectionRefused => "connection refused",
        Error::ConnectionReset => "connection reset",
        Error::TimedOut => "timed out",
        Error::AddressInUse => "address in use",
        Error::NoSuchName => "unknown name",
    }
}

/// Shows how a process ended.
pub struct Ending(pub ExitStatus);

impl fmt::Display for Ending {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            ExitStatus::Exited(code) => write!(formatter, "ended with status {code}"),
            ExitStatus::Killed { vector } => {
                write!(formatter, "crashed: {}", describe_exception(vector))
            }
            ExitStatus::Terminated => formatter.write_str("terminated"),
            ExitStatus::Interrupted => formatter.write_str("interrupted"),
        }
    }
}

fn describe_exception(vector: u8) -> &'static str {
    match vector {
        0 => "division error",
        1 | 3 => "breakpoint",
        4 => "overflow",
        5 => "bound exceeded",
        6 => "invalid instruction",
        12 => "stack fault",
        13 => "protection fault",
        14 => "page fault",
        16 | 19 => "floating-point error",
        17 => "misaligned access",
        _ => "exception",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_error_has_a_message_of_its_own() {
        let messages: HashSet<&str> = Error::ALL.into_iter().map(describe).collect();
        assert_eq!(messages.len(), Error::ALL.len());
        for message in messages {
            assert!(!message.contains(|c: char| c.is_ascii_digit() || c.is_uppercase()));
        }
    }

    #[test]
    fn endings_are_readable() {
        let text = |status| Ending(status).to_string();
        assert_eq!(text(ExitStatus::Exited(-1)), "ended with status -1");
        assert_eq!(text(ExitStatus::Killed { vector: 14 }), "crashed: page fault");
        assert_eq!(text(ExitStatus::Terminated), "terminated");
        assert_eq!(text(ExitStatus::Interrupted), "interrupted");
    }
}
