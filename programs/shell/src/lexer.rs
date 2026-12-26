//! Splits command lines into tokens.
//!
//! The tokens refer to one buffer of text by position. A long command so takes a few large blocks of
//! memory instead of thousands of small ones.

use crate::syntax_error::SyntaxError;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

/// Bytes in one command, over all lines that it goes on in.
pub const COMMAND_BYTES: usize = 64 * 1024;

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
    fn wants_more(self) -> bool {
        matches!(self, Self::Pipe | Self::And | Self::Or)
    }
}

/// A range of positions, in half the size of a `Range<usize>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    start: u32,
    end: u32,
}

impl Span {
    fn new(range: Range<usize>) -> Self {
        // `COMMAND_BYTES` keeps both far below the limit.
        Self { start: range.start as u32, end: range.end as u32 }
    }

    fn range(self) -> Range<usize> {
        self.start as usize..self.end as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    /// The pieces of a word.
    Word(Span),
    Operator(Operator),
}

/// What a `$` stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parameter<'a> {
    Named(&'a str),
    /// `$?`
    Status,
    /// `$#`
    Count,
    /// `$0` to `$9`
    Position(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Meaning {
    Text,
    /// The text is what follows the `$`, without braces.
    Parameter,
}

/// A part of a word in which every character is treated alike.
#[derive(Clone, Copy, Debug)]
struct RawPiece {
    text: Span,
    meaning: Meaning,
    is_quoted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Piece<'a> {
    Text { text: &'a str, is_quoted: bool },
    Parameter { parameter: Parameter<'a>, is_quoted: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    BetweenWords,
    InWord,
    InSingleQuotes,
    InDoubleQuotes,
}

/// Takes a command line by line.
pub struct Lexer {
    text: String,
    pieces: Vec<RawPiece>,
    tokens: Vec<Token>,
    state: State,
    /// Index of the first piece of the word that is being read.
    word_start: usize,
    /// The last line ended with a `\` that joins it to the next one.
    is_joined: bool,
    byte_count: usize,
}

/// The tokens of a whole command.
#[derive(Debug)]
pub struct Tokens {
    text: String,
    pieces: Vec<RawPiece>,
    pub tokens: Vec<Token>,
}

impl Default for Lexer {
    fn default() -> Self {
        Self {
            text: String::new(),
            pieces: Vec::new(),
            tokens: Vec::new(),
            state: State::BetweenWords,
            word_start: 0,
            is_joined: false,
            byte_count: 0,
        }
    }
}

impl Lexer {
    /// Takes the next line, without its end. Returns whether the command goes on in another one.
    pub fn push_line(&mut self, line: &str) -> Result<bool, SyntaxError> {
        self.byte_count = self.byte_count.saturating_add(line.len() + 1);
        if self.byte_count > COMMAND_BYTES {
            return Err(SyntaxError::CommandTooLong);
        }
        if line.contains('\0') {
            return Err(SyntaxError::ZeroByte);
        }
        self.is_joined = false;
        let mut rest = line;
        while let Some(character) = rest.chars().next() {
            let after = &rest[character.len_utf8()..];
            rest = match self.state {
                State::BetweenWords => self.start(character, rest, after)?,
                State::InWord => self.continue_word(character, rest, after)?,
                State::InSingleQuotes => self.continue_single_quotes(character, after),
                State::InDoubleQuotes => self.continue_double_quotes(character, after)?,
            };
        }
        self.end_line();
        Ok(self.is_unfinished())
    }

    /// Ends the command, also if the input has ended too early.
    pub fn finish(mut self) -> Result<Tokens, SyntaxError> {
        if matches!(self.state, State::InSingleQuotes | State::InDoubleQuotes) {
            return Err(SyntaxError::UnfinishedQuotes);
        }
        self.end_word();
        Ok(Tokens { text: self.text, pieces: self.pieces, tokens: self.tokens })
    }

    fn end_line(&mut self) {
        if self.is_joined {
            return;
        }
        match self.state {
            State::InSingleQuotes | State::InDoubleQuotes => self.push_text('\n', true),
            State::BetweenWords | State::InWord => self.end_word(),
        }
    }

    fn is_unfinished(&self) -> bool {
        self.is_joined
            || matches!(self.state, State::InSingleQuotes | State::InDoubleQuotes)
            || matches!(self.tokens.last(), Some(Token::Operator(last)) if last.wants_more())
    }

    /// Handles a character outside a word and returns what is left of the line.
    fn start<'a>(
        &mut self,
        character: char,
        rest: &'a str,
        after: &'a str,
    ) -> Result<&'a str, SyntaxError> {
        if character == '#' {
            return Ok("");
        }
        // Only at the start of a word the 2 names the standard error.
        if let Some(redirection) = rest.strip_prefix("2>") {
            return self.read_error_redirection(redirection);
        }
        self.continue_word(character, rest, after)
    }

    fn read_error_redirection<'a>(&mut self, after: &'a str) -> Result<&'a str, SyntaxError> {
        let (operator, after) = if let Some(after) = after.strip_prefix("&1") {
            if !after.chars().next().is_none_or(ends_word) {
                return Err(SyntaxError::BadDuplicate);
            }
            (Operator::ErrorToOutput, after)
        } else if after.starts_with('&') {
            return Err(SyntaxError::BadDuplicate);
        } else if let Some(after) = after.strip_prefix('>') {
            (Operator::ErrorAppend, after)
        } else {
            (Operator::ErrorOutput, after)
        };
        self.tokens.push(Token::Operator(operator));
        Ok(after)
    }

    /// Handles a character that isn't quoted.
    fn continue_word<'a>(
        &mut self,
        character: char,
        rest: &'a str,
        after: &'a str,
    ) -> Result<&'a str, SyntaxError> {
        if let Some((operator, after)) = read_operator(rest) {
            self.end_word();
            self.tokens.push(Token::Operator(operator));
            return Ok(after);
        }
        match character {
            blank if is_blank(blank) => {
                self.end_word();
                return Ok(after);
            }
            '(' | ')' | '`' | '*' => return Err(SyntaxError::Unsupported(character)),
            _ => {}
        }
        if character == '\\' && after.is_empty() {
            self.is_joined = true;
            return Ok(after);
        }
        self.start_word();
        match character {
            '\'' | '"' => {
                self.state =
                    if character == '"' { State::InDoubleQuotes } else { State::InSingleQuotes };
                // Makes a word even of empty quotes.
                self.push_piece(Meaning::Text, true, "");
                Ok(after)
            }
            '\\' => {
                let mut following = after.chars();
                self.push_text(following.next().unwrap_or('\\'), true);
                Ok(following.as_str())
            }
            '$' => self.read_parameter(after, false),
            _ => {
                self.push_text(character, false);
                Ok(after)
            }
        }
    }

    fn continue_single_quotes<'a>(&mut self, character: char, after: &'a str) -> &'a str {
        if character == '\'' {
            self.state = State::InWord;
        } else {
            self.push_text(character, true);
        }
        after
    }

    fn continue_double_quotes<'a>(
        &mut self,
        character: char,
        after: &'a str,
    ) -> Result<&'a str, SyntaxError> {
        match character {
            '"' => self.state = State::InWord,
            '$' => return self.read_parameter(after, true),
            '\\' if after.is_empty() => self.is_joined = true,
            '\\' => {
                if let Some(escaped) = after.chars().next().filter(|next| "$\"\\".contains(*next)) {
                    self.push_text(escaped, true);
                    return Ok(&after[escaped.len_utf8()..]);
                }
                self.push_text('\\', true);
            }
            _ => self.push_text(character, true),
        }
        Ok(after)
    }

    /// Reads what follows a `$`, which stands for itself if that names nothing.
    fn read_parameter<'a>(
        &mut self,
        after: &'a str,
        is_quoted: bool,
    ) -> Result<&'a str, SyntaxError> {
        if let Some(braced) = after.strip_prefix('{') {
            let (name, after) = braced.split_once('}').ok_or(SyntaxError::BadParameter)?;
            if name.is_empty() || parameter_length(name) != name.len() {
                return Err(SyntaxError::BadParameter);
            }
            self.push_piece(Meaning::Parameter, is_quoted, name);
            return Ok(after);
        }
        let (name, after) = after.split_at(parameter_length(after));
        if name.is_empty() {
            self.push_text('$', is_quoted);
        } else {
            self.push_piece(Meaning::Parameter, is_quoted, name);
        }
        Ok(after)
    }

    fn start_word(&mut self) {
        if self.state == State::BetweenWords {
            self.state = State::InWord;
            self.word_start = self.pieces.len();
        }
    }

    fn end_word(&mut self) {
        if self.state == State::InWord {
            self.tokens.push(Token::Word(Span::new(self.word_start..self.pieces.len())));
        }
        self.state = State::BetweenWords;
    }

    fn push_piece(&mut self, meaning: Meaning, is_quoted: bool, text: &str) {
        let start = self.text.len();
        self.text.push_str(text);
        let text = Span::new(start..self.text.len());
        self.pieces.push(RawPiece { text, meaning, is_quoted });
    }

    /// Adds a character to the last piece of the word, or a piece if that one is of another sort.
    fn push_text(&mut self, character: char, is_quoted: bool) {
        self.text.push(character);
        let end = self.text.len();
        match self.pieces[self.word_start..].last_mut() {
            Some(last) if last.meaning == Meaning::Text && last.is_quoted == is_quoted => {
                last.text.end = end as u32;
            }
            _ => self.pieces.push(RawPiece {
                text: Span::new(end - character.len_utf8()..end),
                meaning: Meaning::Text,
                is_quoted,
            }),
        }
    }
}

impl Tokens {
    pub fn pieces(&self, word: Span) -> impl Iterator<Item = Piece<'_>> {
        self.pieces[word.range()].iter().map(|piece| {
            let text = &self.text[piece.text.range()];
            let is_quoted = piece.is_quoted;
            match piece.meaning {
                Meaning::Text => Piece::Text { text, is_quoted },
                Meaning::Parameter => Piece::Parameter { parameter: parameter(text), is_quoted },
            }
        })
    }
}

fn parameter(name: &str) -> Parameter<'_> {
    match name.as_bytes() {
        b"?" => Parameter::Status,
        b"#" => Parameter::Count,
        [digit @ b'0'..=b'9'] => Parameter::Position(digit - b'0'),
        _ => Parameter::Named(name),
    }
}

/// The length of the name at the start of `text`, or 0 if there is none.
fn parameter_length(text: &str) -> usize {
    match text.as_bytes().first() {
        Some(b'?' | b'#' | b'0'..=b'9') => 1,
        _ => name_length(text),
    }
}

/// The length of the name of a variable at the start of `text`, or 0 if there is none.
pub fn name_length(text: &str) -> usize {
    if text.starts_with(|first: char| first.is_ascii_digit()) {
        return 0;
    }
    text.find(|character: char| !character.is_ascii_alphanumeric() && character != '_')
        .unwrap_or(text.len())
}

fn read_operator(rest: &str) -> Option<(Operator, &str)> {
    // The longer ones come first.
    [
        Operator::And,
        Operator::Or,
        Operator::Append,
        Operator::Pipe,
        Operator::Next,
        Operator::Background,
        Operator::Input,
        Operator::Output,
    ]
    .into_iter()
    .find_map(|operator| Some((operator, rest.strip_prefix(operator.text())?)))
}

fn is_blank(character: char) -> bool {
    matches!(character, ' ' | '\t')
}

fn ends_word(character: char) -> bool {
    is_blank(character) || "|&;<>".contains(character)
}
