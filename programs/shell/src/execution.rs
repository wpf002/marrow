//! Runs commands.

use abi::limits::ARGUMENT_BYTES;
use abi::{Error, ExitStatus};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::iter::zip;
use core::time::Duration;
use user::arguments::Arguments;
use user::error_line;
use user::filesystem::set_current_directory;
use user::message::{Ending, describe};
use user::output::{Output, OutputFailed};
use user::process::{Group, WaitLimit, wait, wait_any};
use utilities::commands;

use crate::expansion::{Environment, TooLong};
use crate::invocation::{self, Invocation, WrongUse};
use crate::lexer::{Lexer, Tokens};
use crate::parser::{Condition, Pipeline, Pipelines, Redirection as Target, Stage, check};
use crate::source::{ReadError, Source};
use crate::stages::{
    Connections, NOT_FOUND, NOT_STARTED, OpenError, Position, Prepared, Redirection, StartError,
    start,
};
use crate::syntax_error::SyntaxError;

const FAILURE: u8 = 1;
const WRONG_USE: u8 = 2;
/// Added to the vector of a CPU exception.
const CRASHED: u8 = 128;
pub const INTERRUPTED: u8 = 130;
const TERMINATED: u8 = 143;

/// What happens after a command.
enum Flow {
    GoOn,
    /// Ctrl+C has ended the command. The rest of the line isn't run.
    Interrupted,
    Exit,
}

struct Shell<'a> {
    environment: Environment,
    is_interactive: bool,
    /// The name of the script in messages.
    script: Option<&'a str>,
    /// Where the current command begins.
    line_number: u64,
}

/// Comes before each message.
struct Origin<'a> {
    script: Option<&'a str>,
    line_number: u64,
}

impl fmt::Display for Origin<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.script {
            Some(script) => write!(formatter, "sh: {script}: line {}", self.line_number),
            None => formatter.write_str("sh"),
        }
    }
}

pub fn main(arguments: &Arguments, output: &mut Output) -> Result<u8, OutputFailed> {
    let (source, name, script, arguments) = match invocation::parse(&arguments.rest) {
        Ok(Invocation::Help) => {
            commands::write_help("sh", |text| output.write(text.as_bytes()))?;
            return Ok(0);
        }
        Ok(Invocation::StandardInput) => (Source::standard_input(), "sh", None, &[][..]),
        Ok(Invocation::Text { text, name, arguments }) => {
            (Source::Text(text), name.unwrap_or("sh"), None, arguments)
        }
        Ok(Invocation::File { path, arguments }) => match Source::script(path) {
            Ok(source) => (source, path, Some(path), arguments),
            Err(error) => {
                error_line!("sh: {path}: {}", describe(error));
                return Ok(if error == Error::NotFound { NOT_FOUND } else { NOT_STARTED });
            }
        },
        Err(WrongUse::UnknownOption(option)) => {
            error_line!("sh: {option}: unknown option");
            return Ok(WRONG_USE);
        }
        Err(WrongUse::NoText) => {
            error_line!("sh: -c: the text is missing");
            return Ok(WRONG_USE);
        }
    };
    let script = if matches!(source, Source::Stream) { Some("standard input") } else { script };
    let shell = Shell {
        environment: Environment::new(name, arguments),
        is_interactive: matches!(source, Source::Terminal),
        script,
        line_number: 0,
    };
    Ok(shell.run(source))
}

impl Shell<'_> {
    /// Runs everything from the source and returns the status of the shell.
    fn run(mut self, mut source: Source) -> u8 {
        let mut next_line = 1;
        loop {
            self.reap();
            self.line_number = next_line;
            let command = match self.read_command(&mut source, &mut next_line) {
                Ok(Some(command)) => command,
                Ok(None) => return self.environment.status,
                Err(ReadError::Interrupted) => {
                    self.environment.status = INTERRUPTED;
                    continue;
                }
                Err(ReadError::Failed(error)) => {
                    self.report(format_args!("can't read: {}", describe(error)));
                    return FAILURE;
                }
                Err(ReadError::NotText) => {
                    self.report(format_args!("the line isn't UTF-8 text"));
                    return WRONG_USE;
                }
            };
            let flow = match command.and_then(|command| check(&command).map(|()| command)) {
                Ok(command) => self.run_command(&command),
                Err(error) => {
                    self.report(format_args!("syntax error: {error}"));
                    self.environment.status = WRONG_USE;
                    if self.is_interactive { Flow::GoOn } else { Flow::Exit }
                }
            };
            match flow {
                Flow::Interrupted if self.is_interactive => {}
                Flow::GoOn => {}
                Flow::Interrupted | Flow::Exit => return self.environment.status,
            }
        }
    }

    /// Reads as many lines as the command has. `None` at the end of the source.
    fn read_command(
        &self,
        source: &mut Source,
        next_line: &mut u64,
    ) -> Result<Option<Result<Tokens, SyntaxError>>, ReadError> {
        let mut lexer = Lexer::default();
        let mut is_continuation = false;
        while let Some(line) = source.next_line(is_continuation)? {
            *next_line += 1;
            is_continuation = true;
            match lexer.push_line(&line) {
                Ok(true) => {}
                Ok(false) => return Ok(Some(lexer.finish())),
                Err(error) => return Ok(Some(Err(error))),
            }
        }
        Ok(is_continuation.then(|| lexer.finish()))
    }

    fn run_command(&mut self, command: &Tokens) -> Flow {
        // The whole command has been checked, so no pipeline is an error.
        for pipeline in Pipelines::new(command).flatten() {
            let is_wanted = match pipeline.condition {
                Condition::Always => true,
                Condition::AfterSuccess => self.environment.status == 0,
                Condition::AfterFailure => self.environment.status != 0,
            };
            if !is_wanted {
                continue;
            }
            match self.run_pipeline(command, &pipeline) {
                Flow::GoOn => {}
                flow => return flow,
            }
        }
        Flow::GoOn
    }

    fn run_pipeline(&mut self, command: &Tokens, pipeline: &Pipeline) -> Flow {
        let mut stages = Vec::new();
        for stage in &pipeline.stages {
            match self.prepare(command, stage) {
                Ok(stage) => stages.push(stage),
                Err(TooLong) => {
                    self.report(format_args!("the words or variables take too much room"));
                    self.environment.status = FAILURE;
                    return Flow::GoOn;
                }
            }
        }
        let is_alone = stages.len() == 1 && !pipeline.is_background;
        let builtin = |stage: &Prepared| Builtin::find(stage.name());
        if let [stage] = &stages[..]
            && is_alone
            && (stage.words.is_empty() || builtin(stage).is_some())
        {
            return self.run_builtin(stage, builtin(stage));
        }
        if let Some(misplaced) = stages.iter().find(|stage| builtin(stage).is_some()) {
            let name = misplaced.name();
            let place = if stages.len() > 1 { "in a pipeline" } else { "in the background" };
            self.report(format_args!("{name}: can't run {place}"));
            self.environment.status = WRONG_USE;
            return Flow::GoOn;
        }
        let started = self.start_all(&stages, pipeline.is_background);
        if pipeline.is_background {
            self.show_background(&started)
        } else {
            self.wait_for_all(&stages, started)
        }
    }

    /// Carries out the assignments and replaces the parameters of one command.
    fn prepare(&mut self, command: &Tokens, stage: &Stage) -> Result<Prepared, TooLong> {
        for &assignment in &stage.assignments {
            self.environment.assign(command, assignment, ARGUMENT_BYTES)?;
        }
        let mut room = ARGUMENT_BYTES;
        let mut words = Vec::with_capacity(stage.words.len());
        for &word in &stage.words {
            words.extend(self.environment.expand(command, word, &mut room)?);
        }
        let mut redirections = Vec::with_capacity(stage.redirections.len());
        for &redirection in &stage.redirections {
            redirections.push(match redirection {
                Target::ErrorToOutput => Redirection::ErrorToOutput,
                Target::File(operator, word) => {
                    let path = self.environment.expand(command, word, &mut room)?;
                    // An empty path is reported when it is opened.
                    Redirection::File(operator, path.unwrap_or_default())
                }
            });
        }
        Ok(Prepared { words, redirections })
    }

    /// Runs a command that needs no process. One without words only opens its files.
    fn run_builtin(&mut self, stage: &Prepared, builtin: Option<Builtin>) -> Flow {
        let position = Position { is_first: true, is_last: true, is_background: false };
        if self.connect(stage, &mut None, position).is_none() {
            self.environment.status = FAILURE;
            return Flow::GoOn;
        }
        let arguments = stage.words.get(1..).unwrap_or(&[]);
        let (status, flow) = match builtin {
            None => (0, Flow::GoOn),
            Some(Builtin::True) => (0, Flow::GoOn),
            Some(Builtin::False) => (FAILURE, Flow::GoOn),
            Some(Builtin::ChangeDirectory) => (self.change_directory(arguments), Flow::GoOn),
            Some(Builtin::Exit) => self.exit(arguments),
        };
        self.environment.status = status;
        flow
    }

    fn change_directory(&self, arguments: &[String]) -> u8 {
        let path = match arguments {
            [] => "/",
            [path] => path,
            _ => {
                self.report(format_args!("cd: too many arguments"));
                return WRONG_USE;
            }
        };
        match set_current_directory(path) {
            Ok(()) => 0,
            Err(error) => {
                self.report(format_args!("cd: {path}: {}", describe(error)));
                FAILURE
            }
        }
    }

    fn exit(&self, arguments: &[String]) -> (u8, Flow) {
        match arguments {
            [] => (self.environment.status, Flow::Exit),
            [status] => match status.parse() {
                Ok(status) => (status, Flow::Exit),
                Err(_) => {
                    self.report(format_args!("exit: {status}: not a number from 0 to 255"));
                    (WRONG_USE, Flow::GoOn)
                }
            },
            _ => {
                self.report(format_args!("exit: too many arguments"));
                (WRONG_USE, Flow::GoOn)
            }
        }
    }

    /// Opens what a command reads and writes, or says why that fails.
    fn connect(
        &self,
        stage: &Prepared,
        previous: &mut Option<user::files::File>,
        position: Position,
    ) -> Option<Connections> {
        let mut connections = match Connections::new(previous, position) {
            Ok(connections) => connections,
            Err(error) => {
                self.report(format_args!("{}", describe(error)));
                return None;
            }
        };
        match connections.redirect(&stage.redirections) {
            Ok(()) => Some(connections),
            Err(OpenError { path, error }) => {
                self.report(format_args!("{path}: {}", describe(error)));
                None
            }
        }
    }

    /// Starts every command that can be started. The others already have their status.
    fn start_all(&self, stages: &[Prepared], is_background: bool) -> Vec<Result<u64, u8>> {
        // The commands of a script stay in its group, so Ctrl+C ends them together with it.
        let mut group = if self.is_interactive { Group::New } else { Group::Same };
        let is_foreground = self.is_interactive && !is_background;
        let mut previous = None;
        let mut results = Vec::with_capacity(stages.len());
        for (index, stage) in stages.iter().enumerate() {
            let is_last = index + 1 == stages.len();
            // The pipe from the command before belongs to this one, even if it can't be started.
            let connections = self.connect(
                stage,
                &mut previous,
                Position { is_first: index == 0, is_last, is_background },
            );
            results.push(match connections {
                None => Err(FAILURE),
                Some(_) if stage.words.is_empty() => Err(0),
                Some(connections) => start(&stage.words, &connections, group, is_foreground)
                    .map_err(|error| self.report_start_error(stage.name(), &error)),
            });
            if let (Group::New, Some(Ok(process))) = (group, results.last()) {
                group = Group::Of(*process);
            }
        }
        results
    }

    fn report_start_error(&self, name: &str, error: &StartError) -> u8 {
        // Ctrl+C has ended the commands before this one.
        if error.status != INTERRUPTED {
            self.report(format_args!("{name}: {}", error.reason));
        }
        error.status
    }

    fn show_background(&mut self, started: &[Result<u64, u8>]) -> Flow {
        let mut separator = "";
        let mut ids = String::new();
        for process in started.iter().flatten() {
            // Writing to a string can't fail.
            let _ = fmt::write(&mut ids, format_args!("{separator}{process}"));
            separator = " ";
        }
        if !ids.is_empty() {
            error_line!("{ids}");
        }
        self.environment.status = started.last().map_or(0, |last| last.err().unwrap_or(0));
        Flow::GoOn
    }

    fn wait_for_all(&mut self, stages: &[Prepared], started: Vec<Result<u64, u8>>) -> Flow {
        let mut flow = Flow::GoOn;
        for (stage, process) in zip(stages, started) {
            let name = stage.name();
            self.environment.status = match process.map(wait) {
                Err(status) => status,
                Ok(Ok(ending)) => {
                    if ending == ExitStatus::Interrupted {
                        flow = Flow::Interrupted;
                    }
                    self.report_ending(name, ending);
                    status_number(ending)
                }
                Ok(Err(error)) => {
                    self.report(format_args!("{name}: {}", describe(error)));
                    FAILURE
                }
            };
        }
        flow
    }

    fn report_ending(&self, name: &str, ending: ExitStatus) {
        match ending {
            ExitStatus::Terminated => error_line!("Terminated"),
            ExitStatus::Killed { .. } => self.report(format_args!("{name}: {}", Ending(ending))),
            ExitStatus::Exited(_) | ExitStatus::Interrupted => {}
        }
    }

    /// Lets go of processes that have ended in the background. It fails if there are none at all.
    fn reap(&self) {
        while let Ok(Some((process, ending))) = wait_any(WaitLimit::AtMost(Duration::ZERO)) {
            if matches!(ending, ExitStatus::Killed { .. } | ExitStatus::Terminated) {
                self.report(format_args!("process {process} {}", Ending(ending)));
            }
        }
    }

    fn report(&self, message: fmt::Arguments) {
        let origin = Origin { script: self.script, line_number: self.line_number };
        error_line!("{origin}: {message}");
    }
}

fn status_number(ending: ExitStatus) -> u8 {
    match ending {
        // The lowest 8 bits.
        ExitStatus::Exited(code) => code as u8,
        ExitStatus::Killed { vector } => CRASHED.saturating_add(vector),
        ExitStatus::Terminated => TERMINATED,
        ExitStatus::Interrupted => INTERRUPTED,
    }
}

#[derive(Clone, Copy)]
enum Builtin {
    ChangeDirectory,
    Exit,
    True,
    False,
}

impl Builtin {
    fn find(name: &str) -> Option<Self> {
        match name {
            "cd" => Some(Self::ChangeDirectory),
            "exit" => Some(Self::Exit),
            "true" => Some(Self::True),
            "false" => Some(Self::False),
            _ => None,
        }
    }
}
