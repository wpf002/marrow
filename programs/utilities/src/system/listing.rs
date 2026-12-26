use crate::context::Context;
use crate::options::Options;
use abi::{Error, FileKind};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use user::filesystem::{names_in, status};
use user::output::OutputFailed;
use user::path::join;
use user::print;

pub fn ls(context: &mut Context, options: &Options) -> Result<(), OutputFailed> {
    let paths = if options.operands.is_empty() { &["."] } else { options.operands };
    let mut separator = "";
    for &path in paths {
        let entries = match status(path) {
            Ok(at) if at.kind == FileKind::Directory => {
                if paths.len() > 1 {
                    print!(context.output, "{separator}{path}:\n")?;
                }
                match names_in(path) {
                    Ok(names) => entries(context, names, |name| join(path, name)),
                    Err(error) => {
                        context.fail(path, error);
                        continue;
                    }
                }
            }
            Ok(_) => entries(context, [path.into()].into(), ToString::to_string),
            Err(error) => {
                context.fail(path, error);
                continue;
            }
        };
        separator = "\n";
        if options.has('l') {
            write_details(context, &entries)?;
        } else {
            for entry in &entries {
                print!(context.output, "{}\n", entry.name)?;
            }
        }
    }
    Ok(())
}

struct Entry {
    name: String,
    kind: &'static str,
    /// Empty for a directory.
    size: String,
}

fn entries(
    context: &mut Context,
    names: Vec<String>,
    path_of: impl Fn(&str) -> String,
) -> Vec<Entry> {
    let mut entries = Vec::with_capacity(names.len());
    for name in names {
        match status(&path_of(&name)) {
            Ok(at) if at.kind == FileKind::Directory => {
                entries.push(Entry { name, kind: "directory", size: String::new() });
            }
            Ok(at) => entries.push(Entry { name, kind: "file", size: at.size.to_string() }),
            // Somebody has removed it since the directory was read.
            Err(Error::NotFound) => {}
            Err(error) => context.fail(&path_of(&name), error),
        }
    }
    entries
}

fn write_details(context: &mut Context, entries: &[Entry]) -> Result<(), OutputFailed> {
    let width = entries.iter().map(|entry| entry.size.len()).max().unwrap_or(0);
    for Entry { name, kind, size } in entries {
        print!(context.output, "{kind:<9}  {size:>width$}  {name}\n")?;
    }
    Ok(())
}
