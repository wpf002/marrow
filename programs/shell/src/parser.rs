//! Finds the pipelines in the tokens of a command.
//!
//! [`check`] goes through all of them before the first one runs. They are parsed again one by one
//! when their turn comes, so only one of them is in memory at a time.

use crate::lexer::{Operator, Piece, Span, Token, Tokens, name_length};
use crate::syntax_error::SyntaxError;
use alloc::vec::Vec;

/// Commands in one pipeline. A process can't have more children.
pub const MOST_STAGES: usize = 16;

/// Under which condition a pipeline runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Condition {
    Always,
    /// It follows `&&`.
    AfterSuccess,
    /// It follows `||`.
    AfterFailure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Redirection {
    /// One of the operators that a file follows, and the word that names it.
    File(Operator, Span),
    /// `2>&1`
    ErrorToOutput,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stage {
    /// Words of the form `NAME=value` before the first other word.
    pub assignments: Vec<Span>,
    pub words: Vec<Span>,
    pub redirections: Vec<Redirection>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pipeline {
    pub condition: Condition,
    /// At least one and at most [`MOST_STAGES`].
    pub stages: Vec<Stage>,
    pub is_background: bool,
}

/// Goes through the pipelines of a command in their order.
pub struct Pipelines<'a> {
    tokens: &'a Tokens,
    position: usize,
    condition: Condition,
}

/// Fails if any part of the command is wrong.
pub fn check(tokens: &Tokens) -> Result<(), SyntaxError> {
    Pipelines::new(tokens).try_for_each(|pipeline| pipeline.map(drop))
}

impl<'a> Pipelines<'a> {
    pub fn new(tokens: &'a Tokens) -> Self {
        Self { tokens, position: 0, condition: Condition::Always }
    }

    fn peek(&self) -> Option<Token> {
        self.tokens.tokens.get(self.position).copied()
    }

    fn parse(&mut self) -> Result<Pipeline, SyntaxError> {
        let condition = self.condition;
        let mut stages = Vec::new();
        loop {
            if stages.len() == MOST_STAGES {
                return Err(SyntaxError::TooManyStages);
            }
            stages.push(self.parse_stage()?);
            if self.peek() != Some(Token::Operator(Operator::Pipe)) {
                break;
            }
            self.position += 1;
        }
        let mut is_background = false;
        self.condition = Condition::Always;
        // A stage ends only at the end or at an operator that is no redirection.
        if let Some(Token::Operator(operator)) = self.peek() {
            self.position += 1;
            match operator {
                Operator::And => self.condition = Condition::AfterSuccess,
                Operator::Or => self.condition = Condition::AfterFailure,
                Operator::Background if condition != Condition::Always => {
                    return Err(SyntaxError::BackgroundList);
                }
                Operator::Background => is_background = true,
                _ => {}
            }
        }
        Ok(Pipeline { condition, stages, is_background })
    }

    fn parse_stage(&mut self) -> Result<Stage, SyntaxError> {
        let mut stage = Stage::default();
        let first = self.position;
        while let Some(token) = self.peek() {
            match token {
                Token::Word(word) => {
                    if stage.words.is_empty() && is_assignment(self.tokens, word) {
                        stage.assignments.push(word);
                    } else {
                        stage.words.push(word);
                    }
                }
                Token::Operator(Operator::ErrorToOutput) => {
                    stage.redirections.push(Redirection::ErrorToOutput);
                }
                Token::Operator(
                    operator @ (Operator::Input
                    | Operator::Output
                    | Operator::Append
                    | Operator::ErrorOutput
                    | Operator::ErrorAppend),
                ) => {
                    self.position += 1;
                    let Some(Token::Word(file)) = self.peek() else {
                        return Err(SyntaxError::NoFile(operator));
                    };
                    stage.redirections.push(Redirection::File(operator, file));
                }
                Token::Operator(
                    Operator::Pipe
                    | Operator::And
                    | Operator::Or
                    | Operator::Next
                    | Operator::Background,
                ) => break,
            }
            self.position += 1;
        }
        if self.position > first {
            return Ok(stage);
        }
        Err(match self.peek() {
            Some(Token::Operator(operator)) => SyntaxError::Unexpected(operator),
            _ => SyntaxError::UnexpectedEnd,
        })
    }
}

impl Iterator for Pipelines<'_> {
    type Item = Result<Pipeline, SyntaxError>;

    fn next(&mut self) -> Option<Self::Item> {
        // After `&&` and `||` something has to follow.
        if self.peek().is_none() && self.condition == Condition::Always {
            return None;
        }
        let pipeline = self.parse();
        if pipeline.is_err() {
            self.position = self.tokens.tokens.len();
            self.condition = Condition::Always;
        }
        Some(pipeline)
    }
}

/// Whether the word starts with an unquoted name and `=`.
fn is_assignment(tokens: &Tokens, word: Span) -> bool {
    match tokens.pieces(word).next() {
        Some(Piece::Text { text, is_quoted: false }) => {
            let length = name_length(text);
            length > 0 && text[length..].starts_with('=')
        }
        _ => false,
    }
}
