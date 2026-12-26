//! The operators of the shell and the limits of a command.

/// Bytes in one command, over all lines that it goes on in.
pub const COMMAND_BYTES: usize = 64 * 1024;

/// Commands in one pipeline. A process can't have more children.
pub const MOST_STAGES: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operator {
    /// `|`
    Pipe,
    /// `&&`
    And,
    /// `||`
    Or,
    /// `;`
    Next,
    /// `&`
    Background,
    /// `<`
    Input,
    /// `>`
    Output,
    /// `>>`
    Append,
    /// `2>`
    ErrorOutput,
    /// `2>>`
    ErrorAppend,
    /// `2>&1`
    ErrorToOutput,
}

impl Operator {
    pub fn text(self) -> &'static str {
        match self {
            Self::Pipe => "|",
            Self::And => "&&",
            Self::Or => "||",
            Self::Next => ";",
            Self::Background => "&",
            Self::Input => "<",
            Self::Output => ">",
            Self::Append => ">>",
            Self::ErrorOutput => "2>",
            Self::ErrorAppend => "2>>",
            Self::ErrorToOutput => "2>&1",
        }
    }

    /// Whether a command has to follow, on the next line if need be.
    pub fn wants_more(self) -> bool {
        matches!(self, Self::Pipe | Self::And | Self::Or)
    }
}
