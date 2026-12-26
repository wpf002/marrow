use crate::context::Context;
use crate::options::Options;
use abi::{Error, FileKind};
use alloc::string::String;
use alloc::vec;
use user::filesystem::{current_directory, make_directory, names_in, remove, resolve, status};
use user::output::OutputFailed;
use user::path::join;
use user::{files, print};

pub fn pwd(context: &mut Context, _options: &Options) -> Result<(), OutputFailed> {
    print!(context.output, "{}\n", current_directory())
}

pub fn sync(context: &mut Context, _options: &Options) -> Result<(), OutputFailed> {
    if let Err(error) = files::sync() {
        context.fail("the disk", error);
    }
    Ok(())
}

pub fn mkdir(context: &mut Context, options: &Options) -> Result<(), OutputFailed> {
    for &path in options.operands {
        let result = if options.has('p') { make_all(path) } else { make_directory(path) };
        if let Err(error) = result {
            context.fail(path, error);
        }
    }
    Ok(())
}

/// Makes a directory and those above it that don't exist.
fn make_all(path: &str) -> Result<(), Error> {
    let path = resolve(path)?;
    let ends = path.match_indices('/').map(|(index, _)| index).skip(1);
    for end in ends.chain([path.len()]) {
        match make_directory(&path[..end]) {
            Ok(()) => {}
            // The root gives `Busy` or this. A file in the way gives the error of the next one.
            Err(_) if status(&path[..end]).is_ok_and(|at| at.kind == FileKind::Directory) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

pub fn rm(context: &mut Context, options: &Options) -> Result<(), OutputFailed> {
    for &path in options.operands {
        if resolve(path).is_ok_and(|path| path == "/") {
            context.fail_with(path, "can't remove the root directory");
            continue;
        }
        match status(path) {
            Err(Error::NotFound) if options.has('f') => {}
            Err(error) => context.fail(path, error),
            Ok(at) if at.kind == FileKind::Directory && !options.has('r') => {
                context.fail(path, Error::IsDirectory);
            }
            Ok(_) => remove_all(context, path),
        }
    }
    Ok(())
}

/// Something that is still to be removed.
struct Step {
    path: String,
    /// What was in it has been removed, or couldn't be.
    is_emptied: bool,
}

/// Keeps a list of its own, because directories can be nested deeper than the stack allows calls.
fn remove_all(context: &mut Context, path: &str) {
    let mut steps = vec![Step { path: path.into(), is_emptied: false }];
    while let Some(step) = steps.pop() {
        match remove(&step.path) {
            Ok(()) => {}
            Err(Error::DirectoryNotEmpty) if !step.is_emptied => match names_in(&step.path) {
                Ok(names) => {
                    let first = steps.len();
                    steps.extend(
                        names
                            .iter()
                            .rev()
                            .map(|name| Step { path: join(&step.path, name), is_emptied: false }),
                    );
                    steps.insert(first, Step { is_emptied: true, ..step });
                }
                Err(error) => context.fail(&step.path, error),
            },
            Err(error) => context.fail(&step.path, error),
        }
    }
}
