//! What a terminal knows: keys nobody has read yet, the line being edited, and the output.

use super::output::OutputBuffer;
use crate::process::ProcessId;
use abi::Error;
use terminal::output::NEW_LINE;
use terminal::{Edit, History, Key, LINE_BYTES, LineEditor};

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
        let key = self.keys[self.start];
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

/// Which read of a program is being served.
#[derive(Clone, Copy)]
pub struct Reader {
    pub group: ProcessId,
    pub uses_history: bool,
    /// [`State::interruptions`] when the read began.
    pub interruptions: u64,
}

pub struct State {
    keys: KeyQueue,
    editor: LineEditor,
    history: History,
    /// The group for which a line is being edited. A reader of another one starts a new line.
    edited_for: Option<ProcessId>,
    finished: Option<FinishedLine>,
    /// How often the user has pressed Ctrl+C or Ctrl+\.
    interruptions: u64,
    pub output: OutputBuffer,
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
        }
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
        self.keys.length = 0;
        self.edited_for = None;
        self.finished = None;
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
        if self.finished.as_ref().is_some_and(|line| line.group != reader.group) {
            self.finished = None;
        }
        while self.finished.is_none() {
            self.edit(reader)?;
        }
        Some(self.take(limit, copy))
    }

    /// Applies one key. `None` if there is none, or no room to show what it does.
    fn edit(&mut self, reader: Reader) -> Option<()> {
        if !self.output.has_room_for_echo() {
            return None;
        }
        if self.edited_for != Some(reader.group) {
            self.editor.start(self.output.column(), &mut self.output);
            self.edited_for = Some(reader.group);
        }
        let key = self.keys.pop()?;
        let history = reader.uses_history.then_some(&self.history);
        let edit = self.editor.press(key, history, &mut self.output);
        if edit == Edit::Continues {
            return Some(());
        }
        if edit == Edit::Finished && reader.uses_history {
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
        copy(&rest[..count])?;
        finished.taken += count;
        if count == rest.len() {
            self.finished = None;
        }
        Ok(count)
    }

    /// Drops the line of a read that ends without a result.
    pub fn abandon(&mut self, reader: Reader) {
        if self.interruptions == reader.interruptions && self.edited_for == Some(reader.group) {
            self.edited_for = None;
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
        let uses_history = group == SHELL;
        Reader { group, uses_history, interruptions: state.interruptions() }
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
