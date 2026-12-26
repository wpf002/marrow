//! What the commands take and what `help` says about them.

use alloc::format;

pub struct CommandOption {
    pub letter: char,
    /// What stands for its value in the help, if it takes one.
    pub value: Option<&'static str>,
    pub help: &'static str,
}

pub struct Command {
    pub name: &'static str,
    /// What follows the name, without the options.
    pub operands: &'static str,
    pub fewest_operands: usize,
    pub most_operands: usize,
    pub summary: &'static str,
    pub options: &'static [CommandOption],
}

const ANY_NUMBER: usize = usize::MAX;

const fn command(
    name: &'static str,
    operands: &'static str,
    (fewest_operands, most_operands): (usize, usize),
    summary: &'static str,
    options: &'static [CommandOption],
) -> Command {
    Command { name, operands, fewest_operands, most_operands, summary, options }
}

const fn flag(letter: char, help: &'static str) -> CommandOption {
    CommandOption { letter, value: None, help }
}

const CONNECT: &[CommandOption] = &[
    flag('r', "send nothing"),
    CommandOption {
        letter: 'w',
        value: Some("SECONDS"),
        help: "how long opening may take, 30 without it",
    },
];

const PING: &[CommandOption] = &[
    CommandOption { letter: 'c', value: Some("COUNT"), help: "how many requests, 4 without it" },
    CommandOption {
        letter: 'i',
        value: Some("SECONDS"),
        help: "from one request to the next, 1 without it",
    },
    CommandOption {
        letter: 'w',
        value: Some("SECONDS"),
        help: "how long to wait for each answer, 1 without it",
    },
];

const SERVE: &[CommandOption] = &[
    CommandOption { letter: 'a', value: Some("ADDRESS"), help: "accept only at this address" },
    CommandOption { letter: 'n', value: Some("COUNT"), help: "end after so many connections" },
];

const LINE_COUNT: CommandOption =
    CommandOption { letter: 'n', value: Some("COUNT"), help: "how many lines, 10 without it" };

const ACCESS: &[CommandOption] = &[
    CommandOption {
        letter: 'm',
        value: Some("MODE"),
        help: "for the owner and for others, such as rwxr-x",
    },
    CommandOption { letter: 'o', value: Some("USER"), help: "the number of the new owner" },
];
const CP: &[CommandOption] = &[flag('r', "copy directories with all that is in them")];
const ECHO: &[CommandOption] = &[flag('n', "don't end the line")];
const GREP: &[CommandOption] = &[
    flag('c', "only count the lines"),
    flag('i', "take upper and lower case as the same"),
    flag('n', "show the numbers of the lines"),
    flag('v', "show the lines without the text"),
];
const LS: &[CommandOption] = &[flag('l', "show the kind, mode, owner and size too")];
const MKDIR: &[CommandOption] = &[flag('p', "make those above too, and accept what exists")];
const RM: &[CommandOption] =
    &[flag('f', "accept what doesn't exist"), flag('r', "remove directories with all in them")];
const SH: &[CommandOption] =
    &[CommandOption { letter: 'c', value: Some("TEXT"), help: "run this text" }];
const SORT: &[CommandOption] = &[
    flag('n', "compare the numbers at the start"),
    flag('r', "reverse the order"),
    flag('u', "show equal lines once"),
];
const WC: &[CommandOption] =
    &[flag('c', "only the bytes"), flag('l', "only the lines"), flag('w', "only the words")];

/// In the order of their names.
pub const ALL: &[Command] = &[
    command("access", "PATH...", (1, ANY_NUMBER), "Change who may use files", ACCESS),
    command("admin", "COMMAND [ARGUMENT...]", (1, ANY_NUMBER), "Run a command as the system", &[]),
    command("cat", "[FILE...]", (0, ANY_NUMBER), "Copy files to the output", &[]),
    command("cd", "[DIRECTORY]", (0, 1), "Change the current directory of the shell", &[]),
    command("connect", "HOST PORT", (2, 2), "Open a TCP connection", CONNECT),
    command("cp", "SOURCE... TARGET", (2, ANY_NUMBER), "Copy files", CP),
    command("echo", "[WORD...]", (0, ANY_NUMBER), "Print words", ECHO),
    command("exit", "[STATUS]", (0, 1), "End the shell", &[]),
    command("false", "", (0, 0), "Fail", &[]),
    command("grep", "TEXT [FILE...]", (1, ANY_NUMBER), "Print the lines that contain a text", GREP),
    command("head", "[FILE...]", (0, ANY_NUMBER), "Print the first lines", &[LINE_COUNT]),
    command("help", "[NAME]", (0, 1), "List the commands, or show one", &[]),
    command("hexdump", "[FILE...]", (0, ANY_NUMBER), "Print bytes as numbers and text", &[]),
    command("kill", "ID...", (1, ANY_NUMBER), "End processes", &[]),
    command("lookup", "NAME...", (1, ANY_NUMBER), "Print the addresses of names", &[]),
    command("ls", "[PATH...]", (0, ANY_NUMBER), "List directories", LS),
    command("mkdir", "PATH...", (1, ANY_NUMBER), "Make directories", MKDIR),
    command("mv", "SOURCE... TARGET", (2, ANY_NUMBER), "Move or rename", &[]),
    command(
        "network",
        "[off | dhcp | static ADDRESS/LENGTH [GATEWAY [SERVER...]]]",
        (0, 6),
        "Show or set the network",
        &[],
    ),
    command("ping", "HOST", (1, 1), "Ask a machine for answers", PING),
    command("ps", "", (0, 0), "List the processes", &[]),
    command("pwd", "", (0, 0), "Print the current directory", &[]),
    command("rm", "PATH...", (1, ANY_NUMBER), "Remove files", RM),
    command(
        "serve",
        "PORT [COMMAND [ARGUMENT...]]",
        (1, ANY_NUMBER),
        "Accept TCP connections",
        SERVE,
    ),
    command("sh", "[FILE [ARGUMENT...]]", (0, ANY_NUMBER), "Run commands", SH),
    command("sleep", "SECONDS", (1, 1), "Wait", &[]),
    command("sort", "[FILE...]", (0, ANY_NUMBER), "Sort lines", SORT),
    command("sync", "", (0, 0), "Make all changes safe from a loss of power", &[]),
    command("tail", "[FILE...]", (0, ANY_NUMBER), "Print the last lines", &[LINE_COUNT]),
    command("true", "", (0, 0), "Succeed", &[]),
    command(
        "user",
        "[list | add NAME | remove NAME | password [NAME]]",
        (0, 2),
        "Show or change the accounts",
        &[],
    ),
    command("wc", "[FILE...]", (0, ANY_NUMBER), "Count lines, words and bytes", WC),
    command("yes", "[TEXT]", (0, 1), "Print a line until ended", &[]),
];

pub fn find(name: &str) -> Option<&'static Command> {
    ALL.iter().find(|command| command.name == name)
}

/// Hands the list of all commands to `write`, line by line.
pub fn write_list<E>(mut write: impl FnMut(&str) -> Result<(), E>) -> Result<(), E> {
    ALL.iter().try_for_each(|command| write(&format!("{:<8} {}\n", command.name, command.summary)))
}

/// Hands the help for one command to `write`. Says nothing about a name that isn't one.
pub fn write_help<E>(name: &str, mut write: impl FnMut(&str) -> Result<(), E>) -> Result<(), E> {
    let Some(command) = find(name) else {
        return Ok(());
    };
    write(command.name)?;
    for option in command.options {
        write(&match option.value {
            Some(value) => format!(" [-{} {value}]", option.letter),
            None => format!(" [-{}]", option.letter),
        })?;
    }
    if !command.operands.is_empty() {
        write(&format!(" {}", command.operands))?;
    }
    write(&format!("\n{}\n", command.summary))?;
    for option in command.options {
        let value = option.value.map_or("".into(), |value| format!(" {value}"));
        write(&format!("  {:<9} {}\n", format!("-{}{value}", option.letter), option.help))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn help(name: &str) -> String {
        let mut text = String::new();
        write_help(name, |part| {
            text.push_str(part);
            Ok::<_, ()>(())
        })
        .unwrap();
        text
    }

    /// The names after `name = ` in the sections `[[bin]]`.
    fn programs() -> BTreeSet<&'static str> {
        let manifest = include_str!("../Cargo.toml");
        let sections = manifest.split("[[bin]]").skip(1);
        sections.map(|section| section.split('"').nth(1).unwrap()).collect()
    }

    #[test]
    fn exactly_the_programs_and_those_from_elsewhere_are_listed() {
        let mut expected = programs();
        assert_eq!(expected.len(), 26);
        expected.extend(["admin", "cd", "exit", "false", "sh", "true", "user"]);
        let listed: Vec<&str> = ALL.iter().map(|command| command.name).collect();
        assert_eq!(listed, expected.into_iter().collect::<Vec<_>>());
    }

    #[test]
    fn help_shows_the_options() {
        assert_eq!(
            help("head"),
            "head [-n COUNT] [FILE...]\nPrint the first lines\n  \
             -n COUNT  how many lines, 10 without it\n"
        );
        assert_eq!(help("ps"), "ps\nList the processes\n");
        assert_eq!(help("nothing"), "");
        let mut lines = 0;
        write_list(|line| {
            lines += 1;
            assert!(line.len() < 80 && line.is_ascii());
            Ok::<_, ()>(())
        })
        .unwrap();
        assert_eq!(lines, ALL.len());
    }
}
