//! Tests of the language from the text to the words.

use crate::expansion::{Environment, TooLong};
use crate::grammar::{COMMAND_BYTES, MOST_STAGES};
use crate::lexer::{Lexer, Tokens};
use crate::parser::{Condition, Pipelines, Redirection, check};
use crate::syntax_error::SyntaxError;
use random::Random;
use std::fmt::Write;
use std::time::{Duration, Instant};

const ROOM: usize = 32 * 1024;

/// Reads a command and checks that exactly its last line ends it.
fn read(text: &str) -> Result<Tokens, SyntaxError> {
    let mut lexer = Lexer::default();
    let mut is_unfinished = true;
    for line in text.split('\n') {
        assert!(is_unfinished, "{text:?} has ended before {line:?}");
        is_unfinished = lexer.push_line(line)?;
    }
    let tokens = lexer.finish()?;
    check(&tokens).map(|()| tokens)
}

fn environment() -> Environment {
    let mut environment = Environment::new("script", &["one", "two words", ""]);
    for assignment in ["NAME=value", "SPACES='a  b'", "EMPTY=", "_x1=y"] {
        let tokens = read(assignment).unwrap();
        let stage = Pipelines::new(&tokens).next().unwrap().unwrap().stages.remove(0);
        environment.assign(&tokens, stage.assignments[0], ROOM).unwrap();
    }
    environment.status = 7;
    environment
}

/// Shows how a command is understood. Each word is in brackets.
fn show(text: &str) -> String {
    let tokens = match read(text) {
        Ok(tokens) => tokens,
        Err(error) => return format!("error: {error}"),
    };
    let environment = environment();
    let expand = |word| match environment.expand(&tokens, word, &mut { ROOM }).unwrap() {
        Some(word) => format!("[{word}]"),
        None => String::new(),
    };
    let mut shown = String::new();
    for pipeline in Pipelines::new(&tokens).map(Result::unwrap) {
        shown += match pipeline.condition {
            Condition::Always if shown.is_empty() => "",
            Condition::Always => " ; ",
            Condition::AfterSuccess => " && ",
            Condition::AfterFailure => " || ",
        };
        for (index, stage) in pipeline.stages.iter().enumerate() {
            shown += if index == 0 { "" } else { " | " };
            for &word in &stage.assignments {
                write!(shown, "set{}", expand(word)).unwrap();
            }
            shown.extend(stage.words.iter().map(|&word| expand(word)));
            for &redirection in &stage.redirections {
                match redirection {
                    Redirection::File(operator, word) => {
                        write!(shown, " {}{}", operator.text(), expand(word)).unwrap();
                    }
                    Redirection::ErrorToOutput => shown += " 2>&1",
                }
            }
        }
        shown += if pipeline.is_background { " &" } else { "" };
    }
    shown
}

#[test]
fn quotes_keep_what_they_should() {
    for (text, expected) in [
        ("echo  a\tb ", "[echo][a][b]"),
        ("'a  b' \"c  d\" e\\ f", "[a  b][c  d][e f]"),
        (r#"'$NAME \' "\$NAME \\ \" \a""#, r#"[$NAME \][$NAME \ " \a]"#),
        (r"\$NAME \' \\ \* \(", r"[$NAME]['][\][*][(]"),
        ("a'b'\"c\"d ''", "[abcd][]"),
        ("'|' \"&&\" '*' \"(`)\"", "[|][&&][*][(`)]"),
        ("a#b '#' #c | (", "[a#b][#]"),
        ("a;#b", "[a]"),
        ("{ ! ~ [ ? } = é", "[{][!][~][[][?][}][=][é]"),
        ("", ""),
        (" # nothing", ""),
    ] {
        assert_eq!(show(text), expected, "{text}");
    }
}

#[test]
fn parameters_are_replaced_and_never_split() {
    for (text, expected) in [
        ("$NAME ${NAME}s $NAMEs \"$NAME!\" $_x1", "[value][values][value!][y]"),
        ("$SPACES \"$SPACES\"", "[a  b][a  b]"),
        ("$EMPTY $EMPTY$EMPTY \"$EMPTY\" ''$EMPTY x$EMPTY", "[][][x]"),
        ("$? $# $0 $1 $2 \"$3\" $4 $10", "[7][3][script][one][two words][][one0]"),
        ("${?} ${#} ${1}0", "[7][3][one0]"),
        ("$ $- \"$\" $'a' a$", "[$][$-][$][$a][a$]"),
        ("> $NAME", " >[value]"),
    ] {
        assert_eq!(show(text), expected, "{text}");
    }
}

#[test]
fn operators_structure_the_command() {
    for (text, expected) in [
        ("a|b && c||d;e & f&", "[a] | [b] && [c] || [d] ; [e] & ; [f] &"),
        ("a <b >c 2>d >>e 2>>f 2>&1", "[a] <[b] >[c] 2>[d] >>[e] 2>>[f] 2>&1"),
        (">a b <c d", "[b][d] >[a] <[c]"),
        ("a2>b 2 >c a 2>&1|d", "[a2][2][a] >[b] >[c] 2>&1 | [d]"),
        ("A=1 B='2 3' c D=4", "set[A=1]set[B=2 3][c][D=4]"),
        ("'A'=1", "[A=1]"),
        ("1A=1 =1 A\\=1", "[1A=1][=1][A=1]"),
        ("A=1 | b", "set[A=1] | [b]"),
    ] {
        assert_eq!(show(text), expected, "{text}");
    }
}

#[test]
fn commands_go_on_in_the_next_line() {
    for (text, expected) in [
        ("a 'b\nc'", "[a][b\nc]"),
        ("a \"b\nc\"", "[a][b\nc]"),
        ("a |\n\nb", "[a] | [b]"),
        ("a && # why\nb ||\nc", "[a] && [b] || [c]"),
        ("a b\\\nc \\\nd", "[a][bc][d]"),
        ("\"a\\\nb\"", "[ab]"),
        ("a '\\\n'", "[a][\\\n]"),
    ] {
        assert_eq!(show(text), expected, "{text}");
    }
}

#[test]
fn malformed_commands_have_a_reason() {
    for (text, expected) in [
        ("'a", "the quotes aren't closed"),
        ("a \"b'", "the quotes aren't closed"),
        ("a |", "unexpected end"),
        ("a &&", "unexpected end"),
        ("| a", "unexpected '|'"),
        ("a | | b", "unexpected '|'"),
        ("a ;; b", "unexpected ';'"),
        ("a & && b", "unexpected '&&'"),
        ("; a", "unexpected ';'"),
        ("a >", "no file after '>'"),
        ("a > | b", "no file after '>'"),
        ("a < < b", "no file after '<'"),
        ("a 2>& 1", "only 1 can follow '2>&'"),
        ("a 2>&12", "only 1 can follow '2>&'"),
        ("a && b &", "'&' can't follow '&&' or '||'"),
        ("a (b)", "'(' needs quotes"),
        ("a `b`", "'`' needs quotes"),
        ("ls *", "'*' needs quotes"),
        ("${", "'${' needs a name and '}'"),
        ("${}", "'${' needs a name and '}'"),
        ("${a b}", "'${' needs a name and '}'"),
        ("\"${10}\"", "'${' needs a name and '}'"),
        ("a \0", "the line has a zero byte"),
    ] {
        assert_eq!(show(text), format!("error: {expected}"), "{text}");
    }
}

#[test]
fn limits_are_errors() {
    let pipeline = |stages: usize| vec!["a"; stages].join("|");
    assert!(read(&pipeline(MOST_STAGES)).is_ok());
    assert_eq!(read(&pipeline(MOST_STAGES + 1)).unwrap_err(), SyntaxError::TooManyStages);
    assert!(read(&"a".repeat(COMMAND_BYTES - 1)).is_ok());
    assert_eq!(read(&"a".repeat(COMMAND_BYTES)).unwrap_err(), SyntaxError::CommandTooLong);
    // Many lines of one command count together.
    let mut lexer = Lexer::default();
    let end = (0..=COMMAND_BYTES).find_map(|_| lexer.push_line("\\").err());
    assert_eq!(end, Some(SyntaxError::CommandTooLong));
}

#[test]
fn values_that_grow_without_end_are_stopped() {
    let mut environment = Environment::new("", &[]);
    let start = read("A=aaaaaaaa").unwrap();
    let double = read("A=$A$A").unwrap();
    let word =
        |tokens: &Tokens| Pipelines::new(tokens).next().unwrap().unwrap().stages[0].assignments[0];
    environment.assign(&start, word(&start), ROOM).unwrap();
    let doublings =
        (0..100).take_while(|_| environment.assign(&double, word(&double), ROOM).is_ok());
    assert_eq!(doublings.count(), 11);
    let failed = (0..100_000).find(|number| {
        let text = format!("B{number}=$A");
        let tokens = read(&text).unwrap();
        environment.assign(&tokens, word(&tokens), ROOM) == Err(TooLong)
    });
    assert!(failed.is_some_and(|number| number < 100), "{failed:?}");
}

#[test]
fn quoted_words_survive_whatever_they_hold() {
    let mut random = Random::new(0x5eed);
    let characters: Vec<char> = (' '..='~').chain(['\t', 'é', '\u{1f600}']).collect();
    for _ in 0..2000 {
        let words: Vec<String> = (0..random.below(5) + 1)
            .map(|_| {
                let length = random.below(12);
                (0..length)
                    .map(|_| characters[random.below(characters.len() as u64) as usize])
                    .collect()
            })
            .collect();
        let single = words.iter().map(|word| format!("'{}' ", word.replace('\'', r"'\''")));
        let double = words.iter().map(|word| {
            let word = word.replace('\\', r"\\").replace('"', "\\\"").replace('$', r"\$");
            format!("\"{word}\" ")
        });
        let expected: String = words.iter().map(|word| format!("[{word}]")).collect();
        assert_eq!(show(&single.collect::<String>()), expected);
        assert_eq!(show(&double.collect::<String>()), expected);
    }
}

#[test]
fn random_input_ends_in_a_command_or_an_error() {
    const PARTS: [&str; 24] = [
        "|", "&", ";", "<", ">", "2>", "2>&1", "&&", "||", "'", "\"", "\\", "$", "${", "}", "NAME",
        "=", " ", "#", "a", "(", "*", "é", "$?",
    ];
    let mut random = Random::new(0xbad);
    let (mut commands, mut errors) = (0, 0);
    for _ in 0..50_000 {
        let mut lexer = Lexer::default();
        let mut result = Ok(true);
        while result == Ok(true) && random.below(8) > 0 {
            let count = random.below(12);
            let line: String =
                (0..count).map(|_| PARTS[random.below(PARTS.len() as u64) as usize]).collect();
            result = lexer.push_line(&line);
        }
        let tokens = result.and_then(|_| lexer.finish());
        match tokens.and_then(|tokens| check(&tokens).map(|()| tokens)) {
            Ok(tokens) => {
                commands += 1;
                let environment = environment();
                for pipeline in Pipelines::new(&tokens).map(Result::unwrap) {
                    assert!((1..=MOST_STAGES).contains(&pipeline.stages.len()));
                    for word in pipeline.stages.iter().flat_map(|stage| &stage.words) {
                        environment.expand(&tokens, *word, &mut { ROOM }).unwrap();
                    }
                }
            }
            Err(_) => errors += 1,
        }
    }
    assert!(commands > 1000 && errors > 1000, "{commands} commands, {errors} errors");
}

/// The time for a text made of `count` parts, which can be longer than a command.
fn time(part: &str, count: usize) -> Duration {
    let parts_in_command = (COMMAND_BYTES - 1) / part.len();
    let text = part.repeat(parts_in_command);
    let started = Instant::now();
    for _ in 0..count.div_ceil(parts_in_command) {
        let mut lexer = Lexer::default();
        lexer.push_line(&text).unwrap();
        let tokens = lexer.finish().unwrap();
        check(&tokens).unwrap();
    }
    started.elapsed()
}

#[test]
fn long_input_takes_time_in_proportion() {
    // Within one command, twice the length must not take four times as long.
    let whole = |part: &str, count: usize| {
        let text = part.repeat(count);
        (0..20)
            .map(|_| {
                let started = Instant::now();
                let mut lexer = Lexer::default();
                lexer.push_line(&text).unwrap();
                check(&lexer.finish().unwrap()).unwrap();
                started.elapsed()
            })
            .min()
            .unwrap()
    };
    for part in ["a ", "a;", "'a'\"b\"", "\\a", "$A", "${A}", "2>&1 "] {
        let most = (COMMAND_BYTES - 1) / part.len();
        let (short, long) = (whole(part, most / 8), whole(part, most / 8 * 8));
        assert!(long < short * 24 + Duration::from_millis(1), "{part:?}: {short:?}, {long:?}");
        assert!(time(part, 100_000) < Duration::from_secs(5), "{part:?}");
    }
}
