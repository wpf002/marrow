//! What the log says about processes.

use super::{ProcessId, ProcessName};
use crate::arch::exception::{ExceptionFrame, PAGE_FAULT, name};
use abi::ExitStatus;
use core::fmt::{self, Write};

/// Displays as the message for a process that an exception ended.
pub struct Killed<'a> {
    pub process: ProcessId,
    pub program: ProcessName,
    pub frame: &'a ExceptionFrame,
    /// Means something only for a page fault.
    pub cr2: u64,
}

impl fmt::Display for Killed<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { process, program, frame, cr2 } = self;
        write!(
            formatter,
            "process {process} ({program}) killed: exception {} ({}), error code {:#x}",
            frame.vector,
            name(frame.vector),
            frame.error_code
        )?;
        if frame.vector == PAGE_FAULT as u64 {
            write!(formatter, ", address {cr2:#018x}")?;
        }
        write!(formatter, ", rip {:#018x}", frame.rip)
    }
}

/// Displays as how a process ended.
pub struct Ended(pub ExitStatus);

impl fmt::Display for Ended {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            ExitStatus::Exited(code) => write!(formatter, "exit code {code}"),
            ExitStatus::Killed { vector } => {
                write!(formatter, "exception {vector} ({})", name(vector.into()))
            }
            ExitStatus::Terminated => formatter.write_str("ended by another process"),
            ExitStatus::Interrupted => formatter.write_str("ended by the user"),
        }
    }
}

/// Displays text from a program with every byte replaced that isn't printable ASCII, so that a
/// program can't end its line or control the terminal. The console indents what doesn't fit in a row.
pub struct ProgramText<'a>(pub &'a [u8]);

impl fmt::Display for ProgramText<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        const REPLACEMENT: char = '?';
        self.0.iter().try_for_each(|&byte| {
            let is_printable = byte == b' ' || byte.is_ascii_graphic();
            formatter.write_char(if is_printable { byte.into() } else { REPLACEMENT })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn killed(frame: &ExceptionFrame) -> String {
        let process = ProcessId::from_number(12);
        Killed { process, program: ProcessName::new(b"hello"), frame, cr2: 0x1000 }.to_string()
    }

    #[test]
    fn the_end_of_a_process_is_told_in_words() {
        let shown = |status| Ended(status).to_string();
        assert_eq!(shown(ExitStatus::Exited(-1)), "exit code -1");
        assert_eq!(shown(ExitStatus::Killed { vector: 14 }), "exception 14 (page fault)");
        assert_eq!(shown(ExitStatus::Terminated), "ended by another process");
    }

    #[test]
    fn only_a_page_fault_has_an_address() {
        let mut frame =
            ExceptionFrame { vector: 14, error_code: 0x15, rip: 0x40_0000, ..Default::default() };
        assert_eq!(
            killed(&frame),
            "process 12 (hello) killed: exception 14 (page fault), error code 0x15, \
             address 0x0000000000001000, rip 0x0000000000400000"
        );
        frame.vector = 6;
        frame.error_code = 0;
        assert_eq!(
            killed(&frame),
            "process 12 (hello) killed: exception 6 (invalid opcode), error code 0x0, \
             rip 0x0000000000400000"
        );
    }

    #[test]
    fn text_from_a_program_stays_on_its_line() {
        assert_eq!(ProgramText(b"").to_string(), "");
        assert_eq!(
            ProgramText(b" a~\n[error]\r\x1b\x7f\x80\xff\0").to_string(),
            " a~?[error]??????"
        );
    }
}
