use crate::context::{Context, InputError};
use crate::numbers::parse_number;
use crate::options::Options;
use crate::text::{Counts, FirstLines, LastLines, Order, ROW_BYTES, Row, SortedLines, contains};
use alloc::vec::Vec;
use user::input::Input;
use user::output::OutputFailed;
use user::print;

const DEFAULT_LINE_COUNT: u64 = 10;
/// The statuses of `grep`.
const NOTHING_FOUND: u8 = 1;
const SEARCH_FAILED: u8 = 2;

pub fn cat(context: &mut Context, options: &Options) -> Result<(), OutputFailed> {
    context.for_each_other_input(options.operands, |context, _, input| {
        for_each_piece(input, |piece| {
            context.output.write(piece)?;
            // Whoever waits at the other end gets each part as it comes.
            context.output.flush()?;
            Ok(true)
        })
    })
}

/// Hands the input to `action` piece by piece, until it returns false.
fn for_each_piece(
    input: &mut Input,
    mut action: impl FnMut(&[u8]) -> Result<bool, InputError>,
) -> Result<(), InputError> {
    loop {
        let piece = input.fill()?;
        let count = piece.len();
        if count == 0 || !action(piece)? {
            return Ok(());
        }
        input.consume(count);
    }
}

pub fn echo(context: &mut Context, options: &Options) -> Result<(), OutputFailed> {
    for (index, word) in options.operands.iter().enumerate() {
        let separator = if index == 0 { "" } else { " " };
        print!(context.output, "{separator}{word}")?;
    }
    if options.has('n') { Ok(()) } else { context.output.write(b"\n") }
}

pub fn grep(context: &mut Context, options: &Options) -> Result<(), OutputFailed> {
    // There is one, because the table of commands asks for it.
    let Some((text, paths)) = options.operands.split_first() else {
        return Ok(());
    };
    let shows_names = paths.len() > 1;
    let mut has_any = false;
    context.for_each_other_input(paths, |context, name, input| {
        let prefix = if shows_names { (name, ":") } else { ("", "") };
        let mut line = Vec::new();
        let (mut number, mut count) = (0_u64, 0_u64);
        while input.read_line(&mut line)? {
            number += 1;
            let content = line.strip_suffix(b"\n").unwrap_or(&line);
            if contains(content, text.as_bytes(), options.has('i')) != options.has('v') {
                count += 1;
                if !options.has('c') {
                    print!(context.output, "{}{}", prefix.0, prefix.1)?;
                    if options.has('n') {
                        print!(context.output, "{number}:")?;
                    }
                    context.output.write(content)?;
                    context.output.write(b"\n")?;
                }
            }
            line.clear();
        }
        has_any |= count > 0;
        if options.has('c') {
            print!(context.output, "{}{}{count}\n", prefix.0, prefix.1)?;
        }
        Ok(())
    })?;
    if context.status != 0 {
        context.status = SEARCH_FAILED;
    } else if !has_any {
        context.status = NOTHING_FOUND;
    }
    Ok(())
}

/// The value of `-n`, or `None` after reporting that it is wrong.
fn line_count(context: &mut Context, options: &Options) -> Option<u64> {
    let Some(text) = options.value('n') else {
        return Some(DEFAULT_LINE_COUNT);
    };
    let count = parse_number(text);
    if count.is_none() {
        context.fail_use(format_args!("-n: {text}: not a number"));
    }
    count
}

/// Separates the lines of several files.
fn write_heading(
    context: &mut Context,
    options: &Options,
    is_first: &mut bool,
    name: &str,
) -> Result<(), OutputFailed> {
    if options.operands.len() > 1 {
        let separator = if *is_first { "" } else { "\n" };
        print!(context.output, "{separator}{name}:\n")?;
    }
    *is_first = false;
    Ok(())
}

pub fn head(context: &mut Context, options: &Options) -> Result<(), OutputFailed> {
    let Some(count) = line_count(context, options) else {
        return Ok(());
    };
    let mut is_first = true;
    context.for_each_other_input(options.operands, |context, name, input| {
        write_heading(context, options, &mut is_first, name)?;
        let mut lines = FirstLines::new(count);
        if lines.is_done() {
            return Ok(());
        }
        for_each_piece(input, |piece| {
            context.output.write(lines.take(piece))?;
            Ok(!lines.is_done())
        })
    })
}

pub fn tail(context: &mut Context, options: &Options) -> Result<(), OutputFailed> {
    let Some(count) = line_count(context, options) else {
        return Ok(());
    };
    let mut is_first = true;
    context.for_each_input(options.operands, |context, name, input| {
        write_heading(context, options, &mut is_first, name)?;
        let mut lines = LastLines::new(count);
        for_each_piece(input, |piece| {
            lines.add(piece)?;
            Ok(true)
        })?;
        for part in lines.parts() {
            context.output.write(part)?;
        }
        Ok(())
    })
}

pub fn hexdump(context: &mut Context, options: &Options) -> Result<(), OutputFailed> {
    context.for_each_other_input(options.operands, |context, _, input| {
        let mut row = Vec::with_capacity(ROW_BYTES);
        let mut position = 0;
        loop {
            let available = input.fill()?;
            let count = available.len().min(ROW_BYTES - row.len());
            row.extend_from_slice(&available[..count]);
            input.consume(count);
            // The input ends, or the row is full.
            if row.len() == ROW_BYTES || count == 0 {
                if !row.is_empty() {
                    print!(context.output, "{}\n", Row { position, bytes: &row })?;
                }
                position += row.len() as u64;
                row.clear();
            }
            if count == 0 {
                return Ok(());
            }
        }
    })
}

pub fn sort(context: &mut Context, options: &Options) -> Result<(), OutputFailed> {
    let mut lines = SortedLines::default();
    context.for_each_input(options.operands, |_, _, input| {
        // Growing step by step would need more than twice the room.
        lines.reserve(usize::try_from(input.size()).unwrap_or(usize::MAX))?;
        loop {
            let start = lines.text().len();
            if !input.read_line(lines.text())? {
                return Ok(());
            }
            lines.end_line(start)?;
        }
    })?;
    // Part of the lines in order would look like all of them.
    if context.has_failed() {
        return Ok(());
    }
    lines.sort(Order {
        is_numeric: options.has('n'),
        is_reversed: options.has('r'),
        is_unique: options.has('u'),
    });
    for line in lines.lines() {
        context.output.write(line)?;
        context.output.write(b"\n")?;
    }
    Ok(())
}

pub fn wc(context: &mut Context, options: &Options) -> Result<(), OutputFailed> {
    let mut total = Counts::default();
    context.for_each_input(options.operands, |context, name, input| {
        let mut counts = Counts::default();
        for_each_piece(input, |piece| {
            counts.add(piece);
            Ok(true)
        })?;
        total += counts;
        let name = if options.operands.is_empty() { "" } else { name };
        Ok(write_counts(context, options, counts, name)?)
    })?;
    if options.operands.len() > 1 {
        write_counts(context, options, total, "total")?;
    }
    Ok(())
}

fn write_counts(
    context: &mut Context,
    options: &Options,
    counts: Counts,
    name: &str,
) -> Result<(), OutputFailed> {
    let shows_all = !['c', 'l', 'w'].into_iter().any(|letter| options.has(letter));
    let mut separator = "";
    for (letter, count) in [('l', counts.lines), ('w', counts.words), ('c', counts.bytes)] {
        if shows_all || options.has(letter) {
            print!(context.output, "{separator}{count}")?;
            separator = " ";
        }
    }
    let separator = if name.is_empty() { "" } else { separator };
    print!(context.output, "{separator}{name}\n")
}

pub fn yes(context: &mut Context, options: &Options) -> Result<(), OutputFailed> {
    let text = options.operands.first().unwrap_or(&"y");
    loop {
        print!(context.output, "{text}\n")?;
    }
}
