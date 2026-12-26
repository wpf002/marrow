//! Splits the arguments of a utility into options and the rest.

use crate::commands::Command;
use alloc::vec::Vec;
use core::fmt;

#[derive(Debug, PartialEq, Eq)]
pub struct Options<'a> {
    given: Vec<(char, Option<&'a str>)>,
    pub operands: &'a [&'a str],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    UnknownOption(char),
    MissingValue(char),
    TooFew,
    TooMany,
    /// `--help` was given.
    HelpWanted,
}

impl fmt::Display for Problem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownOption(letter) => write!(formatter, "-{letter}: unknown option"),
            Self::MissingValue(letter) => write!(formatter, "-{letter}: the value is missing"),
            Self::TooFew => formatter.write_str("too few arguments"),
            Self::TooMany => formatter.write_str("too many arguments"),
            Self::HelpWanted => formatter.write_str("help is wanted"),
        }
    }
}

impl<'a> Options<'a> {
    pub fn parse(command: &Command, arguments: &'a [&'a str]) -> Result<Self, Problem> {
        let mut given = Vec::new();
        let mut rest = arguments;
        while let [argument, following @ ..] = rest {
            // A single `-` means the standard input.
            let Some(letters) = argument.strip_prefix('-').filter(|letters| !letters.is_empty())
            else {
                break;
            };
            rest = following;
            match letters {
                "-" => break,
                "-help" => return Err(Problem::HelpWanted),
                _ => rest = parse_letters(command, letters, rest, &mut given)?,
            }
        }
        if rest.len() < command.fewest_operands {
            return Err(Problem::TooFew);
        }
        if rest.len() > command.most_operands {
            return Err(Problem::TooMany);
        }
        Ok(Self { given, operands: rest })
    }

    pub fn has(&self, letter: char) -> bool {
        self.given.iter().any(|&(given, _)| given == letter)
    }

    /// The last one counts.
    pub fn value(&self, letter: char) -> Option<&'a str> {
        self.given.iter().rev().find(|&&(given, _)| given == letter)?.1
    }
}

/// Returns the arguments that are left after a value was taken from them.
fn parse_letters<'a>(
    command: &Command,
    letters: &'a str,
    rest: &'a [&'a str],
    given: &mut Vec<(char, Option<&'a str>)>,
) -> Result<&'a [&'a str], Problem> {
    for (index, letter) in letters.char_indices() {
        let option = command.options.iter().find(|option| option.letter == letter);
        if option.ok_or(Problem::UnknownOption(letter))?.value.is_none() {
            given.push((letter, None));
            continue;
        }
        let joined = &letters[index + letter.len_utf8()..];
        if !joined.is_empty() {
            given.push((letter, Some(joined)));
            return Ok(rest);
        }
        let (value, rest) = rest.split_first().ok_or(Problem::MissingValue(letter))?;
        given.push((letter, Some(value)));
        return Ok(rest);
    }
    Ok(rest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::find;

    #[test]
    fn options_come_first_and_can_be_joined() {
        let parse = |arguments| Options::parse(find("grep").unwrap(), arguments).unwrap();
        let options = parse(&["-in", "-v", "text", "-c"]);
        assert!(options.has('i') && options.has('n') && options.has('v') && !options.has('c'));
        assert_eq!(options.operands, ["text", "-c"]);
        assert_eq!(parse(&["--", "-c"]).operands, ["-c"]);
        assert_eq!(parse(&["-", "a"]).operands, ["-", "a"]);
        assert_eq!(parse(&["", "a"]).operands, ["", "a"]);
    }

    #[test]
    fn values_follow_directly_or_as_the_next_argument() {
        let parse = |arguments| Options::parse(find("head").unwrap(), arguments);
        for arguments in [&["-n", "3", "a"][..], &["-n3", "a"], &["-n", "9", "-n3", "a"]] {
            let options = parse(arguments).unwrap();
            assert_eq!((options.value('n'), options.operands), (Some("3"), &["a"][..]));
        }
        assert_eq!(parse(&["a", "-n"]).unwrap().value('n'), None);
        assert_eq!(parse(&["-n"]), Err(Problem::MissingValue('n')));
    }

    #[test]
    fn wrong_use_is_found() {
        let parse = |name, arguments| Options::parse(find(name).unwrap(), arguments).unwrap_err();
        assert_eq!(parse("ls", &["-lx"]), Problem::UnknownOption('x'));
        assert_eq!(parse("ls", &["-é"]), Problem::UnknownOption('é'));
        assert_eq!(parse("ls", &["--long"]), Problem::UnknownOption('-'));
        assert_eq!(parse("cp", &["a"]), Problem::TooFew);
        assert_eq!(parse("pwd", &["a"]), Problem::TooMany);
        assert_eq!(parse("cp", &["-r", "--help"]), Problem::HelpWanted);
    }
}
