//! What a terminal knows: keys nobody has read yet, the line being edited, and the output.

use super::output::OutputBuffer;
use crate::process::ProcessId;
use abi::Error;
use terminal::output::NEW_LINE;
use terminal::{Decoder, Edit, History, Key, LINE_BYTES, LineEditor};

const _: () = assert!(LINE_BYTES == abi::limits::LINE_BYTES);

/// Enough for a few pasted lines.
const KEYS: usize = 4096;

/// Keys that wait for a program to read.
struct KeyQueue {
    keys: [Key; KEYS],
    start: usize,
    length: usize,
}

impl KeyQueue {
    const fn new() -> Self {
        Self { keys: [Key::Enter; KEYS], start: 0, length: 0 }
    }

    /// Drops the key if the queue is full.
    fn push(&mut self, key: Key) {
        if self.length < KEYS {
            self.keys[(self.start + self.length) % KEYS] = key;
            self.length += 1;
        }
    }

    fn pop(&mut self) -> Option<Key> {
        if self.length == 0 {
            return None;
        }
        // Nothing stays of what may be part of a password.
        let key = core::mem::replace(&mut self.keys[self.start], Key::Enter);
        self.start = (self.start + 1) % KEYS;
        self.length -= 1;
        Some(key)
    }
}

/// A line that a program hasn't read completely.
struct FinishedLine {
    /// The group that it was typed for. Nobody else gets the rest of it.
    group: ProcessId,
    /// The end of the input, which reads as no bytes.
    is_end_of_input: bool,
    /// Bytes that were read already.
    taken: usize,
}

/// Which call reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadKind {
    Line,
    /// Earlier lines can be brought back.
    WithHistory,
    /// Nothing of the line is shown or kept.
    Secret,
}

/// Which read of a program is being served.
#[derive(Clone, Copy)]
pub struct Reader {
    pub group: ProcessId,
    pub kind: ReadKind,
    /// [`State::interruptions`] when the read began.
    pub interruptions: u64,
}

pub struct State {
    keys: KeyQueue,
    editor: LineEditor,
    history: History,
    /// The group for which a line is being edited, and whether it is secret. Another reader starts a
    /// new line.
    edited_for: Option<(ProcessId, bool)>,
    finished: Option<FinishedLine>,
    /// How often the user has pressed Ctrl+C or Ctrl+\.
    interruptions: u64,
    pub output: OutputBuffer,
    /// For keys that a window sends.
    decoder: Decoder,
}

/// Where the editor writes what nobody may see.
struct Nowhere;

impl Extend<u8> for Nowhere {
    fn extend<Bytes: IntoIterator<Item = u8>>(&mut self, _: Bytes) {}
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

impl State {
    pub const fn new() -> Self {
        Self {
            keys: KeyQueue::new(),
            editor: LineEditor::new(),
            history: History::new(),
            edited_for: None,
            finished: None,
            interruptions: 0,
            output: OutputBuffer::new(),
            decoder: Decoder::new(),
        }
    }

    /// Makes it that of a new terminal, without a copy of the whole on the stack.
    pub fn reset(&mut self, columns: usize) {
        while self.keys.pop().is_some() {}
        self.drop_line();
        self.history.clear();
        self.editor.set_columns(columns);
        self.output = OutputBuffer::new();
        self.decoder = Decoder::new();
    }

    /// Takes the next byte that a window sends.
    pub fn decode(&mut self, byte: u8) -> Option<Key> {
        self.decoder.decode(byte)
    }

    pub fn resize(&mut self, columns: usize) {
        match self.edited_for {
            Some((_, false)) => self.editor.resize(columns, &mut self.output),
            Some((_, true)) => self.editor.resize(columns, &mut Nowhere),
            None => self.editor.set_columns(columns),
        }
    }

    /// Forgets the line that is being edited or read.
    fn drop_line(&mut self) {
        self.editor.wipe();
        self.edited_for = None;
        self.finished = None;
    }

    pub fn interruptions(&self) -> u64 {
        self.interruptions
    }

    /// Takes a key that doesn't interrupt anything.
    pub fn press(&mut self, key: Key) {
        self.keys.push(key);
    }

    /// Takes Ctrl+C or Ctrl+\\. `has_ended_any` says whether that ends programs, whose output then
    /// isn't shown any more.
    pub fn interrupt(&mut self, key: Key, has_ended_any: bool) {
        self.interruptions += 1;
        while self.keys.pop().is_some() {}
        self.drop_line();
        if has_ended_any {
            self.output.clear();
        }
        let shown = if key == Key::Interrupt { b"^C\n" } else { b"^\\\n" };
        self.output.extend(*shown);
    }

    /// Edits the line with the waiting keys until it is complete, and then lets `copy` take at most
    /// `limit` bytes of it, which must not be zero. What `copy` doesn't take stays for the next read.
    /// `None` if there is nothing to read yet.
    pub fn read(
        &mut self,
        reader: Reader,
        limit: usize,
        copy: impl FnOnce(&[u8]) -> Result<(), Error>,
    ) -> Option<Result<usize, Error>> {
        if self.interruptions != reader.interruptions {
            return Some(Err(Error::Interrupted));
        }
        self.finish_line(reader)?;
        Some(self.take(limit, copy))
    }

    /// Edits the line with the waiting keys. `None` if that doesn't complete it.
    pub fn finish_line(&mut self, reader: Reader) -> Option<()> {
        if self.finished.as_ref().is_some_and(|line| line.group != reader.group) {
            self.drop_line();
        }
        while self.finished.is_none() {
            self.edit(reader)?;
        }
        Some(())
    }

    /// Applies one key. `None` if there is none, or no room to show what it does.
    fn edit(&mut self, reader: Reader) -> Option<()> {
        if !self.output.has_room_for_echo() {
            return None;
        }
        let is_secret = reader.kind == ReadKind::Secret;
        if self.edited_for != Some((reader.group, is_secret)) {
            self.editor.wipe();
            self.editor.start(self.output.column(), &mut self.output);
            self.edited_for = Some((reader.group, is_secret));
        }
        let key = self.keys.pop()?;
        let uses_history = reader.kind == ReadKind::WithHistory;
        let history = uses_history.then_some(&self.history);
        let edit = if is_secret {
            self.editor.press(key, None, &mut Nowhere)
        } else {
            self.editor.press(key, history, &mut self.output)
        };
        if edit == Edit::Continues {
            return Some(());
        }
        if edit == Edit::Finished && is_secret {
            self.output.extend([NEW_LINE]);
        }
        if edit == Edit::Finished && uses_history {
            self.history.add(self.editor.line());
        }
        self.edited_for = None;
        let is_end_of_input = edit == Edit::EndOfInput;
        self.finished = Some(FinishedLine { group: reader.group, is_end_of_input, taken: 0 });
        Some(())
    }

    fn take(
        &mut self,
        limit: usize,
        copy: impl FnOnce(&[u8]) -> Result<(), Error>,
    ) -> Result<usize, Error> {
        let Some(finished) = &mut self.finished else { return Ok(0) };
        if finished.is_end_of_input {
            self.finished = None;
            return Ok(0);
        }
        let mut bytes = [0; LINE_BYTES + 1];
        let line = self.editor.line();
        bytes[..line.len()].copy_from_slice(line);
        bytes[line.len()] = NEW_LINE;
        let rest = &bytes[finished.taken..=line.len()];
        let count = rest.len().min(limit);
        let is_whole = count == rest.len();
        let copied = copy(&rest[..count]);
        core::hint::black_box(&mut bytes).fill(0);
        copied?;
        finished.taken += count;
        if is_whole {
            self.drop_line();
        }
        Ok(count)
    }

    /// Drops the unfinished line of another group than the one that has just got the foreground, so
    /// that its reader starts anew if the foreground comes back.
    pub fn pass_to(&mut self, group: ProcessId) {
        if self.edited_for.is_some_and(|(editing, _)| editing != group) {
            self.drop_line();
        }
    }

    /// Drops the line of a read that ends without a result.
    pub fn abandon(&mut self, reader: Reader) {
        let is_edited = self.edited_for.is_some_and(|(group, _)| group == reader.group);
        if self.interruptions == reader.interruptions && is_edited {
            self.drop_line();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHELL: ProcessId = ProcessId::from_number(2);
    const PROGRAM: ProcessId = ProcessId::from_number(3);

    fn press_all(state: &mut State, text: &str) {
        text.bytes().filter_map(Key::from_ascii).for_each(|key| state.press(key));
    }

    fn reader(state: &State, group: ProcessId) -> Reader {
        let kind = if group == SHELL { ReadKind::WithHistory } else { ReadKind::Line };
        Reader { group, kind, interruptions: state.interruptions() }
    }

    fn read(state: &mut State, group: ProcessId, limit: usize) -> Option<Result<String, Error>> {
        let mut text = Vec::new();
        let result = state.read(reader(state, group), limit, |bytes| {
            text.extend(bytes);
            Ok(())
        });
        result.map(|result| {
            result.map(|count| {
                assert_eq!(count, text.len());
                String::from_utf8(text).unwrap()
            })
        })
    }

    fn shown(state: &mut State) -> String {
        let mut text = Vec::new();
        let mut part = [0; 100];
        loop {
            let count = state.output.take(&mut part);
            if count == 0 {
                return String::from_utf8(text).unwrap();
            }
            text.extend(&part[..count]);
        }
    }

    fn line(text: &str) -> Option<Result<String, Error>> {
        Some(Ok(text.to_owned()))
    }

    #[test]
    fn keys_wait_unseen_until_a_program_reads() {
        let mut state = State::new();
        press_all(&mut state, "one\rtw");
        assert_eq!(shown(&mut state), "");
        assert_eq!(read(&mut state, SHELL, 99), line("one\n"));
        assert_eq!(shown(&mut state), "one\n", "the next line belongs to the next read");
        assert_eq!(read(&mut state, SHELL, 99), None);
        press_all(&mut state, "o\r");
        assert_eq!(read(&mut state, SHELL, 99), line("two\n"));
        assert_eq!(shown(&mut state), "two\n");
    }

    #[test]
    fn a_small_buffer_gets_the_line_in_parts() {
        let mut state = State::new();
        press_all(&mut state, "abcde\rx\r");
        for part in ["ab", "cd", "e\n", "x\n"] {
            assert_eq!(read(&mut state, SHELL, 2), line(part));
        }
        press_all(&mut state, "a\r");
        for part in ["a", "\n"] {
            assert_eq!(read(&mut state, SHELL, 1), line(part));
        }
        assert_eq!(read(&mut state, SHELL, 1), None);
    }

    #[test]
    fn the_rest_of_a_line_is_not_for_another_group() {
        let mut state = State::new();
        press_all(&mut state, "for the program\rls\r");
        assert_eq!(read(&mut state, PROGRAM, 3), line("for"));
        assert_eq!(read(&mut state, SHELL, 99), line("ls\n"));
    }

    #[test]
    fn a_line_that_was_begun_is_not_for_another_group() {
        let mut state = State::new();
        press_all(&mut state, "for the program");
        assert_eq!(read(&mut state, PROGRAM, 99), None);
        press_all(&mut state, "ls\r");
        assert_eq!(read(&mut state, SHELL, 99), line("ls\n"));
        press_all(&mut state, "new\r");
        assert_eq!(read(&mut state, PROGRAM, 99), line("new\n"));
    }

    fn read_secret(state: &mut State, group: ProcessId) -> Option<Result<String, Error>> {
        let secret_reader = Reader { kind: ReadKind::Secret, ..reader(state, group) };
        let mut text = String::new();
        let result = state.read(secret_reader, 99, |bytes| {
            text.extend(bytes.iter().copied().map(char::from));
            Ok(())
        });
        result.map(|result| result.map(|_| text))
    }

    #[test]
    fn a_secret_is_neither_shown_nor_kept() {
        let mut state = State::new();
        press_all(&mut state, "hidden");
        assert_eq!(read_secret(&mut state, SHELL), None);
        state.resize(40);
        press_all(&mut state, "!\r");
        assert_eq!(read_secret(&mut state, SHELL), line("hidden!\n"));
        assert_eq!(shown(&mut state), "\n");
        assert_eq!(state.editor.line(), b"");
        state.press(Key::Up);
        state.press(Key::Enter);
        assert_eq!(read(&mut state, SHELL, 99), line("\n"), "not in the history");
    }

    #[test]
    fn a_secret_that_was_begun_does_not_become_a_shown_line() {
        let mut state = State::new();
        press_all(&mut state, "hidden");
        assert_eq!(read_secret(&mut state, SHELL), None);
        press_all(&mut state, "ls\r");
        assert_eq!(read(&mut state, SHELL, 99), line("ls\n"));
        assert_eq!(shown(&mut state), "ls\n");
    }

    #[test]
    fn a_begun_line_ends_with_the_foreground() {
        let mut state = State::new();
        press_all(&mut state, "half");
        assert_eq!(read(&mut state, SHELL, 99), None);
        state.pass_to(SHELL);
        press_all(&mut state, "+");
        assert_eq!(read(&mut state, SHELL, 99), None);
        state.pass_to(PROGRAM);
        press_all(&mut state, "ls\r");
        assert_eq!(read(&mut state, SHELL, 99), line("ls\n"));
        press_all(&mut state, "whole\r");
        assert_eq!(read(&mut state, SHELL, 3), line("who"));
        state.pass_to(PROGRAM);
        assert_eq!(read(&mut state, SHELL, 3), line("le\n"), "the user has finished that one");
    }

    #[test]
    fn a_copy_that_fails_keeps_the_line() {
        let mut state = State::new();
        press_all(&mut state, "ab\r");
        let as_reader = reader(&state, SHELL);
        let result = state.read(as_reader, 9, |_| Err(Error::BadAddress));
        assert_eq!(result, Some(Err(Error::BadAddress)));
        assert_eq!(read(&mut state, SHELL, 9), line("ab\n"));
    }

    #[test]
    fn end_of_input_reads_as_nothing_once() {
        let mut state = State::new();
        press_all(&mut state, "\x04a\r");
        assert_eq!(read(&mut state, SHELL, 9), line(""));
        assert_eq!(read(&mut state, SHELL, 9), line("a\n"));
    }

    #[test]
    fn only_reads_that_ask_for_it_use_the_history() {
        let mut state = State::new();
        press_all(&mut state, "secret\r");
        assert_eq!(read(&mut state, PROGRAM, 99), line("secret\n"));
        press_all(&mut state, "ls\r");
        assert_eq!(read(&mut state, SHELL, 99), line("ls\n"));
        for (group, expected) in [(SHELL, "ls\n"), (PROGRAM, "\n")] {
            state.press(Key::Up);
            state.press(Key::Up);
            state.press(Key::Enter);
            assert_eq!(read(&mut state, group, 99), line(expected));
        }
    }

    #[test]
    fn an_interruption_drops_the_line_and_all_keys() {
        let mut state = State::new();
        press_all(&mut state, "abc");
        let waiting = reader(&state, SHELL);
        assert_eq!(read(&mut state, SHELL, 99), None);
        assert!(state.output.push_text(b"!"));
        press_all(&mut state, "def\r");
        state.interrupt(Key::Interrupt, false);
        assert_eq!(state.read(waiting, 99, |_| Ok(())), Some(Err(Error::Interrupted)));
        assert_eq!(shown(&mut state), "abc!^C\n");
        press_all(&mut state, "x");
        assert_eq!(read(&mut state, SHELL, 99), None);
        state.abandon(waiting);
        press_all(&mut state, "y\r");
        assert_eq!(read(&mut state, SHELL, 99), line("xy\n"), "a late reader changes nothing");
    }

    #[test]
    fn output_of_programs_that_were_ended_is_dropped() {
        let mut state = State::new();
        while state.output.push_text(b"y\n") {}
        state.interrupt(Key::InterruptAll, true);
        assert_eq!(shown(&mut state), "^\\\n");
    }

    #[test]
    fn keys_wait_while_there_is_no_room_to_show_them() {
        let mut state = State::new();
        while state.output.push_text(b"x") {}
        while state.output.has_room_for_echo() {
            state.output.extend(*b"x");
        }
        press_all(&mut state, "a\r");
        assert_eq!(read(&mut state, SHELL, 9), None);
        shown(&mut state);
        assert_eq!(read(&mut state, SHELL, 9), line("a\n"));
    }

    #[test]
    fn a_full_queue_drops_further_keys() {
        let mut state = State::new();
        press_all(&mut state, &"abc\r".repeat(KEYS / 4 + 5));
        for _ in 0..KEYS / 4 {
            assert_eq!(read(&mut state, SHELL, 9), line("abc\n"));
            shown(&mut state);
        }
        assert_eq!(read(&mut state, SHELL, 9), None);
    }
}
