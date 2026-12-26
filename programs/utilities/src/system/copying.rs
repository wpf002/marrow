use crate::context::Context;
use crate::options::Options;
use abi::{Error, FileKind, OpenFlags};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use user::filesystem::{make_directory, names_in, open, open_to_read, rename, resolve, status};
use user::output::OutputFailed;
use user::path::{is_within, join, last_name};

const BUFFER_BYTES: usize = 64 * 1024;
const SAME: &str = "is the same as the target";
const ALREADY_WRITTEN: &str = "has the same target as one before it";
const INTO_ITSELF: &str = "can't go into itself";

pub fn cp(context: &mut Context, options: &Options) -> Result<(), OutputFailed> {
    for_each_target(context, options, |context, source, target| match status(source) {
        Ok(at) if at.kind == FileKind::Directory && !options.has('r') => {
            context.fail(source, Error::IsDirectory);
            false
        }
        Ok(_) => {
            copy_all(context, source, target);
            true
        }
        Err(error) => {
            context.fail(source, error);
            false
        }
    });
    Ok(())
}

pub fn mv(context: &mut Context, options: &Options) -> Result<(), OutputFailed> {
    for_each_target(context, options, |context, source, target| match rename(source, target) {
        Ok(()) => true,
        Err(error) => {
            context.fail(source, error);
            false
        }
    });
    Ok(())
}

/// Finds out where each source goes, refuses what makes no sense, and hands the rest to `action`,
/// which returns whether it wrote the target. A later source can't replace what an earlier one wrote.
fn for_each_target(
    context: &mut Context,
    options: &Options,
    mut action: impl FnMut(&mut Context, &str, &str) -> bool,
) {
    // There are at least two, because the table of commands asks for them.
    let Some((target, sources)) = options.operands.split_last() else {
        return;
    };
    let is_directory = status(target).is_ok_and(|at| at.kind == FileKind::Directory);
    if sources.len() > 1 && !is_directory {
        context.fail(target, Error::NotDirectory);
        return;
    }
    let mut written: Vec<String> = Vec::new();
    for source in sources {
        let resolved = match resolve(source) {
            Ok(resolved) => resolved,
            Err(error) => {
                context.fail(source, error);
                continue;
            }
        };
        let target = match last_name(&resolved) {
            Some(name) if is_directory => join(target, name),
            _ => String::from(*target),
        };
        if written.contains(&target) {
            context.fail_with(source, ALREADY_WRITTEN);
            continue;
        }
        match check(source, &resolved, &target) {
            Ok(()) => {
                if action(context, source, &target) {
                    written.push(target);
                }
            }
            Err(reason) => context.fail_with(source, reason),
        }
    }
}

fn check(source: &str, resolved_source: &str, target: &str) -> Result<(), &'static str> {
    let (Ok(from), Ok(resolved_target)) = (status(source), resolve(target)) else {
        // The action finds the same error and reports it.
        return Ok(());
    };
    if status(target).is_ok_and(|to| to.node == from.node) {
        return Err(SAME);
    }
    // Without links, a path inside the directory always begins with its path.
    if from.kind == FileKind::Directory && is_within(&resolved_target, resolved_source) {
        return Err(INTO_ITSELF);
    }
    Ok(())
}

/// Copies a file or a directory with all that is in it. Keeps a list of its own, because directories
/// can be nested deeper than the stack allows calls.
fn copy_all(context: &mut Context, source: &str, target: &str) {
    let mut left: Vec<(String, String)> = vec![(source.into(), target.into())];
    while let Some((source, target)) = left.pop() {
        match status(&source).map(|at| at.kind) {
            Ok(FileKind::Directory) => {
                if let Err(error) = make_target(&target) {
                    context.fail(&target, error);
                    continue;
                }
                match names_in(&source) {
                    Ok(names) => left.extend(
                        names.iter().rev().map(|name| (join(&source, name), join(&target, name))),
                    ),
                    Err(error) => context.fail(&source, error),
                }
            }
            Ok(_) => match copy_file(&source, &target) {
                Ok(()) => {}
                Err(CopyError::Source(error)) => context.fail(&source, error),
                Err(CopyError::Target(error)) => context.fail(&target, error),
            },
            Err(error) => context.fail(&source, error),
        }
    }
}

/// A directory that is there already takes the files too.
fn make_target(path: &str) -> Result<(), Error> {
    match make_directory(path) {
        Err(Error::AlreadyExists) if status(path)?.kind == FileKind::Directory => Ok(()),
        result => result,
    }
}

enum CopyError {
    Source(Error),
    Target(Error),
}

fn copy_file(source: &str, target: &str) -> Result<(), CopyError> {
    let from = open_to_read(source).map_err(CopyError::Source)?;
    let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE;
    let to = open(target, flags).map_err(CopyError::Target)?;
    let mut buffer = vec![0; BUFFER_BYTES];
    loop {
        match from.read(&mut buffer).map_err(CopyError::Source)? {
            0 => return Ok(()),
            count => to.write_all(&buffer[..count]).map_err(CopyError::Target)?,
        }
    }
}
