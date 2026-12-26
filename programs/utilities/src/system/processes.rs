use crate::commands;
use crate::context::Context;
use crate::numbers::{parse_number, parse_seconds};
use crate::options::Options;
use abi::layout::PAGE_SIZE;
use user::output::OutputFailed;
use user::process::{is_running, list, terminate};
use user::{print, system};

const KIBIBYTE: u64 = 1024;

pub fn help(context: &mut Context, options: &Options) -> Result<(), OutputFailed> {
    match options.operands.first() {
        None => commands::write_list(|line| context.output.write(line.as_bytes())),
        Some(name) if commands::find(name).is_some() => context.show_help(name),
        Some(name) => {
            context.fail_with(name, "no such command");
            Ok(())
        }
    }
}

pub fn kill(context: &mut Context, options: &Options) -> Result<(), OutputFailed> {
    for &text in options.operands {
        match parse_number(text).map(terminate) {
            Some(Ok(())) => {}
            Some(Err(error)) => context.fail_without_rights(text, error),
            None => context.fail_with(text, "not a process id"),
        }
    }
    Ok(())
}

pub fn ps(context: &mut Context, _options: &Options) -> Result<(), OutputFailed> {
    print!(context.output, "    ID  Parent   Group   User   Memory  State    Name\n")?;
    for entry in list() {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                context.fail("the processes", error);
                break;
            }
        };
        let memory = entry.pages.saturating_mul(PAGE_SIZE) / KIBIBYTE;
        let state = if is_running(&entry) { "running" } else { "ended" };
        let name = entry.name().unwrap_or("?");
        print!(
            context.output,
            "{:>6}  {:>6}  {:>6}  {:>5}  {memory:>3} KiB  {state:<7}  {name}\n",
            entry.id,
            entry.parent,
            entry.group,
            entry.user,
        )?;
    }
    Ok(())
}

pub fn sleep(context: &mut Context, options: &Options) -> Result<(), OutputFailed> {
    for text in options.operands {
        match parse_seconds(text) {
            Some(duration) => system::sleep(duration),
            None => context.fail_use(format_args!("{text}: not a number of seconds")),
        }
    }
    Ok(())
}
