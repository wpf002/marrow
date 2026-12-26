//! What every utility needs around its work.

use crate::commands;
use crate::options::{Options, Problem};
use abi::FileKind;
use core::fmt::Display;
use user::arguments::Arguments;
use user::error_line;
use user::filesystem::open_to_read;
use user::input::Input;
use user::message::describe;
use user::output::{Output, OutputFailed};
use user::streams::{Stream, standard};
use user::system::user_id;

pub const FAILURE: u8 = 1;
pub const WRONG_USE: u8 = 2;

/// Stands for the standard input in place of a file.
const STANDARD_INPUT: &str = "-";

/// The work of a utility. Everything that goes wrong is in the [`Context`], except for the output.
pub type Main = fn(&mut Context, &Options) -> Result<(), OutputFailed>;

pub struct Context<'a> {
    pub name: &'static str,
    pub output: &'a mut Output,
    pub status: u8,
}

pub fn run(
    name: &'static str,
    arguments: &Arguments,
    output: &mut Output,
    main: Main,
) -> Result<u8, OutputFailed> {
    let mut context = Context { name, output, status: 0 };
    let Some(command) = commands::find(name) else {
        context.fail_use("no help for this program");
        return Ok(context.status);
    };
    match Options::parse(command, &arguments.rest) {
        Ok(options) => main(&mut context, &options)?,
        Err(Problem::HelpWanted) => context.show_help(name)?,
        Err(problem) => context.fail_use(problem),
    }
    Ok(context.status)
}

impl Context<'_> {
    pub fn has_failed(&self) -> bool {
        self.status != 0
    }

    /// Reports what went wrong with a file, a process or the like. The rest goes on.
    pub fn fail(&mut self, subject: &str, error: abi::Error) {
        self.fail_with(subject, describe(error));
    }

    /// As [`Self::fail`], for what the system may do and other users may not.
    pub fn fail_without_rights(&mut self, subject: &str, error: abi::Error) {
        if error == abi::Error::NotPermitted && user_id().0 != abi::SYSTEM_USER {
            self.fail_with(subject, "not permitted without `admin`");
        } else {
            self.fail(subject, error);
        }
    }

    pub fn fail_with(&mut self, subject: &str, reason: impl Display) {
        self.report(format_args!("{subject}: {reason}"));
        self.status = self.status.max(FAILURE);
    }

    pub fn fail_use(&mut self, reason: impl Display) {
        self.report(format_args!("{reason}"));
        self.status = WRONG_USE;
    }

    fn report(&mut self, message: core::fmt::Arguments) {
        // What came before on the output is shown before. If that fails, the next write tells.
        let _ = self.output.flush();
        error_line!("{}: {message}", self.name);
    }

    pub fn show_help(&mut self, name: &str) -> Result<(), OutputFailed> {
        commands::write_help(name, |text| self.output.write(text.as_bytes()))
    }

    /// As [`Self::for_each_input`], for commands that write while they read. Refuses a file that is the
    /// standard output as well, because they would read what they have written without end.
    pub fn for_each_other_input(
        &mut self,
        paths: &[&str],
        mut action: impl FnMut(&mut Self, &str, &mut Input) -> Result<(), InputError>,
    ) -> Result<(), OutputFailed> {
        let output = standard(Stream::Output).and_then(|output| output.status().ok());
        let output = output.filter(|output| output.kind == FileKind::File);
        self.for_each_input(paths, |context, name, input| {
            let status = input.status()?;
            if status.kind == FileKind::File && output.is_some_and(|at| at.node == status.node) {
                context.fail_with(name, "is the output too");
                return Ok(());
            }
            action(context, name, input)
        })
    }

    /// Opens each file, or the standard input if there is none, and hands it to `action`. Reports the
    /// errors of both.
    pub fn for_each_input(
        &mut self,
        paths: &[&str],
        mut action: impl FnMut(&mut Self, &str, &mut Input) -> Result<(), InputError>,
    ) -> Result<(), OutputFailed> {
        let paths = if paths.is_empty() { &[STANDARD_INPUT] } else { paths };
        for &path in paths {
            let (name, input) = if path == STANDARD_INPUT {
                ("standard input", Input::standard())
            } else {
                (path, open_to_read(path).map(Input::from_file))
            };
            let result = match input {
                Ok(mut input) => action(self, name, &mut input),
                Err(error) => Err(InputError::Input(error)),
            };
            match result {
                Ok(()) => {}
                Err(InputError::Input(error)) => self.fail(name, error),
                Err(InputError::Output) => return Err(OutputFailed),
            }
        }
        Ok(())
    }
}

/// Which side of a copy has failed.
pub enum InputError {
    /// The next file may still work.
    Input(abi::Error),
    Output,
}

impl From<abi::Error> for InputError {
    fn from(error: abi::Error) -> Self {
        Self::Input(error)
    }
}

impl From<OutputFailed> for InputError {
    fn from(OutputFailed: OutputFailed) -> Self {
        Self::Output
    }
}

impl From<crate::text::OutOfMemory> for InputError {
    fn from(_: crate::text::OutOfMemory) -> Self {
        Self::Input(abi::Error::OutOfMemory)
    }
}
