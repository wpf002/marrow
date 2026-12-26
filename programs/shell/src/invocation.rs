//! What the arguments of the shell ask for.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invocation<'a> {
    Help,
    StandardInput,
    /// `sh FILE [ARGUMENT...]`
    File {
        path: &'a str,
        arguments: &'a [&'a str],
    },
    /// `sh -c TEXT [NAME ARGUMENT...]`
    Text {
        text: &'a str,
        name: Option<&'a str>,
        arguments: &'a [&'a str],
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WrongUse<'a> {
    UnknownOption(&'a str),
    /// `-c` without a text.
    NoText,
}

pub fn parse<'a>(arguments: &'a [&'a str]) -> Result<Invocation<'a>, WrongUse<'a>> {
    match arguments {
        [] | ["-" | "--"] => Ok(Invocation::StandardInput),
        ["--help", ..] => Ok(Invocation::Help),
        ["-c"] | ["-c", "--"] => Err(WrongUse::NoText),
        ["-c", "--", text, rest @ ..] | ["-c", text, rest @ ..] => {
            let (name, arguments) = match rest {
                [name, arguments @ ..] => (Some(*name), arguments),
                [] => (None, rest),
            };
            Ok(Invocation::Text { text, name, arguments })
        }
        ["--", path, arguments @ ..] => Ok(Invocation::File { path, arguments }),
        [option, ..] if option.starts_with('-') => Err(WrongUse::UnknownOption(option)),
        [path, arguments @ ..] => Ok(Invocation::File { path, arguments }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_choose_the_source() {
        assert_eq!(parse(&[]), Ok(Invocation::StandardInput));
        assert_eq!(parse(&["--help"]), Ok(Invocation::Help));
        let file = Invocation::File { path: "a", arguments: &["-c", "b"] };
        assert_eq!(parse(&["a", "-c", "b"]), Ok(file));
        assert_eq!(parse(&["--", "a", "-c", "b"]), Ok(file));
        let text = Invocation::Text { text: "t", name: None, arguments: &[] };
        assert_eq!(parse(&["-c", "t"]), Ok(text));
        let text = Invocation::Text { text: "t", name: Some("n"), arguments: &["a"] };
        assert_eq!(parse(&["-c", "t", "n", "a"]), Ok(text));
        assert_eq!(parse(&["-c"]), Err(WrongUse::NoText));
        assert_eq!(parse(&["-x", "a"]), Err(WrongUse::UnknownOption("-x")));
    }
}
