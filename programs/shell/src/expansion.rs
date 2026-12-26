//! Variables and the words that they appear in.

use crate::lexer::{Parameter, Piece, Span, Tokens};
use alloc::borrow::{Cow, ToOwned};
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Bytes that all variables can take. The rest of the memory is left to commands.
const VARIABLE_BYTES: usize = 512 * 1024;
/// About what the map needs for a variable besides its name and value.
const BYTES_PER_VARIABLE: usize = 96;

/// The words or the variables of a command would take more room than there is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooLong;

/// What the parameters of a command stand for.
pub struct Environment {
    /// `$0`
    name: String,
    /// `$1` and up.
    arguments: Vec<String>,
    /// `$?`
    pub status: u8,
    variables: BTreeMap<String, String>,
    variable_bytes: usize,
}

impl Environment {
    pub fn new(name: &str, arguments: &[&str]) -> Self {
        Self {
            name: name.to_owned(),
            arguments: arguments.iter().map(|&argument| argument.to_owned()).collect(),
            status: 0,
            variables: BTreeMap::new(),
            variable_bytes: 0,
        }
    }

    fn value(&self, parameter: Parameter) -> Cow<'_, str> {
        let value = match parameter {
            Parameter::Status => return Cow::Owned(self.status.to_string()),
            Parameter::Count => return Cow::Owned(self.arguments.len().to_string()),
            Parameter::Position(0) => Some(&self.name),
            Parameter::Position(number) => self.arguments.get(usize::from(number) - 1),
            Parameter::Named(name) => self.variables.get(name),
        };
        Cow::Borrowed(value.map_or("", String::as_str))
    }

    /// Replaces the parameters in a word. `None` if nothing is left of it. `room` is how many bytes
    /// the result can take, and shrinks by its length.
    pub fn expand(
        &self,
        tokens: &Tokens,
        word: Span,
        room: &mut usize,
    ) -> Result<Option<String>, TooLong> {
        let mut result = String::new();
        let mut is_there = false;
        for piece in tokens.pieces(word) {
            let (text, is_quoted) = match piece {
                Piece::Text { text, .. } => (Cow::Borrowed(text), true),
                Piece::Parameter { parameter, is_quoted } => (self.value(parameter), is_quoted),
            };
            *room = room.checked_sub(text.len()).ok_or(TooLong)?;
            is_there |= is_quoted || !text.is_empty();
            result.push_str(&text);
        }
        Ok(is_there.then_some(result))
    }

    /// Carries out a word of the form `NAME=value`.
    pub fn assign(&mut self, tokens: &Tokens, word: Span, room: usize) -> Result<(), TooLong> {
        let mut room = room;
        let text = self.expand(tokens, word, &mut room)?.unwrap_or_default();
        if let Some((name, value)) = text.split_once('=') {
            let size = |value: &str| BYTES_PER_VARIABLE + name.len() + value.len();
            let replaced = self.variables.get(name).map_or(0, |old| size(old));
            let byte_count = self.variable_bytes - replaced + size(value);
            if byte_count > VARIABLE_BYTES {
                return Err(TooLong);
            }
            self.variable_bytes = byte_count;
            self.variables.insert(name.to_owned(), value.to_owned());
        }
        Ok(())
    }
}
