//! What can be wrong with a command line.

use crate::lexer::{COMMAND_BYTES, Operator};
use crate::parser::MOST_STAGES;
use core::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyntaxError {
    CommandTooLong,
    ZeroByte,
    UnfinishedQuotes,
    /// The character would mean something that the shell can't do.
    Unsupported(char),
    /// `2>&` without a 1 that stands alone.
    BadDuplicate,
    /// `${` without a name and a closing brace.
    BadParameter,
    Unexpected(Operator),
    UnexpectedEnd,
    /// No word follows this redirection.
    NoFile(Operator),
    TooManyStages,
    /// `&` after more than one pipeline.
    BackgroundList,
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CommandTooLong => {
                write!(formatter, "the command is longer than {} KiB", COMMAND_BYTES / 1024)
            }
            Self::ZeroByte => formatter.write_str("the line has a zero byte"),
            Self::UnfinishedQuotes => formatter.write_str("the quotes aren't closed"),
            Self::Unsupported(character) => {
                write!(formatter, "'{character}' needs quotes")
            }
            Self::BadDuplicate => formatter.write_str("only 1 can follow '2>&'"),
            Self::BadParameter => formatter.write_str("'${' needs a name and '}'"),
            Self::Unexpected(operator) => write!(formatter, "unexpected '{}'", operator.text()),
            Self::UnexpectedEnd => formatter.write_str("unexpected end"),
            Self::NoFile(operator) => write!(formatter, "no file after '{}'", operator.text()),
            Self::TooManyStages => {
                write!(formatter, "more than {MOST_STAGES} commands in a pipeline")
            }
            Self::BackgroundList => formatter.write_str("'&' can't follow '&&' or '||'"),
        }
    }
}
