//! The line that the user edits, and how it looks in its row.

use crate::output::{BACK, ERASE_TO_END, NEW_LINE};
use crate::{COLUMNS, History, Key, LINE_BYTES};

/// A line gets a row of its own if fewer columns than this are left after the prompt, or fewer than
/// half of the row.
const FEWEST_COLUMNS: usize = 20;

/// What a key did to the line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    /// The line isn't complete.
    Continues,
    /// Enter was pressed.
    Finished,
    /// Ctrl+D was pressed in an empty line.
    EndOfInput,
}

/// A line of text with a cursor. Takes up one row at most, and scrolls sideways if it is longer than
/// that.
pub struct LineEditor {
    line: [u8; LINE_BYTES],
    length: usize,
    cursor: usize,
    /// Columns of the terminal.
    columns: usize,
    /// How many characters fit in the row.
    width: usize,
    /// The first character that is shown.
    first_shown: usize,
    /// How many characters are shown.
    shown: usize,
    /// Which earlier line this one came from, or 0.
    age: usize,
    /// The user's own line while an earlier one is shown.
    draft: [u8; LINE_BYTES],
    draft_length: usize,
}

impl Default for LineEditor {
    fn default() -> Self {
        Self::new()
    }
}

impl LineEditor {
    pub const fn new() -> Self {
        Self {
            line: [0; LINE_BYTES],
            length: 0,
            cursor: 0,
            columns: COLUMNS,
            width: 0,
            first_shown: 0,
            shown: 0,
            age: 0,
            draft: [0; LINE_BYTES],
            draft_length: 0,
        }
    }

    /// Starts an empty line at a column of the row.
    pub fn start(&mut self, column: usize, output: &mut impl Extend<u8>) {
        self.width = self.columns_after(column).unwrap_or_else(|| {
            output.extend([NEW_LINE]);
            self.columns - 1
        });
        self.length = 0;
        self.cursor = 0;
        self.first_shown = 0;
        self.shown = 0;
        self.age = 0;
    }

    /// How many characters fit after a prompt. `None` if they are too few.
    fn columns_after(&self, column: usize) -> Option<usize> {
        // The last column stays free, because terminals differ in what they do after it.
        let left = (self.columns - 1).saturating_sub(column);
        (column == 0 || left >= FEWEST_COLUMNS.min(self.columns / 2)).then_some(left)
    }

    /// Sets the number of columns, which is at least two, for lines that start later.
    pub fn set_columns(&mut self, columns: usize) {
        self.columns = columns;
    }

    /// As [`Self::set_columns`], while a line is edited. It moves to a row of its own if its row
    /// has become too short for what it shows, because terminals differ in what they do with that.
    pub fn resize(&mut self, columns: usize, output: &mut impl Extend<u8>) {
        let start = self.columns - 1 - self.width;
        self.columns = columns;
        match self.columns_after(start) {
            Some(width) if self.shown <= width => self.width = width,
            _ => {
                output.extend([NEW_LINE]);
                self.width = columns - 1;
                self.first_shown = self.cursor;
                self.shown = 0;
            }
        }
        // As much as fits, with the cursor where it was before if that is possible.
        let old_column = self.cursor - self.first_shown;
        self.first_shown =
            if self.length <= self.width { 0 } else { self.cursor.saturating_sub(self.width / 2) };
        self.redraw(old_column, output);
    }

    /// Writes all that is shown, from column `position` of the line on.
    fn redraw(&mut self, position: usize, output: &mut impl Extend<u8>) {
        let shown = (self.length - self.first_shown).min(self.width);
        output.extend(core::iter::repeat_n(BACK, position));
        self.write_from(0, 0, shown, output);
        output.extend([ERASE_TO_END]);
        self.write_from(
            shown,
            self.cursor - self.first_shown,
            self.cursor - self.first_shown,
            output,
        );
        self.shown = shown;
    }

    /// Overwrites the line and everything that was kept of it.
    pub fn wipe(&mut self) {
        for bytes in [&mut self.line, &mut self.draft] {
            // The compiler can't leave this out, although nothing reads the bytes any more.
            core::hint::black_box(bytes).fill(0);
        }
        self.length = 0;
        self.cursor = 0;
        self.draft_length = 0;
    }

    pub fn line(&self) -> &[u8] {
        &self.line[..self.length]
    }

    /// Applies a key and shows the change. Up and Down work only with a `history`.
    pub fn press(
        &mut self,
        key: Key,
        history: Option<&History>,
        output: &mut impl Extend<u8>,
    ) -> Edit {
        match key {
            Key::Enter => {
                output.extend([NEW_LINE]);
                return Edit::Finished;
            }
            Key::EndOfInput if self.length == 0 => return Edit::EndOfInput,
            Key::Character(byte) => self.insert(byte, output),
            Key::Backspace if self.cursor > 0 => {
                self.delete(self.cursor - 1, self.cursor, output);
            }
            Key::Delete if self.cursor < self.length => {
                self.delete(self.cursor, self.cursor + 1, output);
            }
            Key::DeleteToStart => self.delete(0, self.cursor, output),
            Key::DeleteToEnd => self.delete(self.cursor, self.length, output),
            Key::Left => self.move_to(self.cursor.saturating_sub(1), output),
            Key::Right => self.move_to((self.cursor + 1).min(self.length), output),
            Key::Home => self.move_to(0, output),
            Key::End => self.move_to(self.length, output),
            Key::Up => self.recall(history, self.age + 1, output),
            Key::Down if self.age > 0 => self.recall(history, self.age - 1, output),
            Key::Backspace
            | Key::Delete
            | Key::Down
            | Key::EndOfInput
            | Key::Interrupt
            | Key::InterruptAll => {}
        }
        Edit::Continues
    }

    fn insert(&mut self, byte: u8, output: &mut impl Extend<u8>) {
        if self.length == LINE_BYTES {
            return;
        }
        self.line.copy_within(self.cursor..self.length, self.cursor + 1);
        self.line[self.cursor] = byte;
        self.length += 1;
        self.show(self.cursor, self.cursor + 1, output);
    }

    fn delete(&mut self, start: usize, end: usize, output: &mut impl Extend<u8>) {
        if start == end {
            return;
        }
        self.line.copy_within(end..self.length, start);
        self.length -= end - start;
        self.show(start, start, output);
    }

    fn move_to(&mut self, cursor: usize, output: &mut impl Extend<u8>) {
        self.show(self.length, cursor, output);
    }

    /// Replaces the line with an earlier one, or with the user's own for age 0.
    fn recall(&mut self, history: Option<&History>, age: usize, output: &mut impl Extend<u8>) {
        let Some(history) = history else { return };
        if self.age == 0 {
            self.draft = self.line;
            self.draft_length = self.length;
        }
        let line =
            if age == 0 { Some(&self.draft[..self.draft_length]) } else { history.line(age) };
        let Some(line) = line else { return };
        let length = line.len().min(LINE_BYTES);
        self.line[..length].copy_from_slice(&line[..length]);
        self.length = length;
        self.age = age;
        self.show(0, length, output);
    }

    /// Moves the cursor and updates the row. The text has changed from `first_changed` on.
    fn show(&mut self, first_changed: usize, cursor: usize, output: &mut impl Extend<u8>) {
        let old_column = self.cursor - self.first_shown;
        let old_first_shown = self.first_shown;
        if cursor < self.first_shown || cursor > self.first_shown + self.width {
            self.first_shown = cursor.saturating_sub(self.width / 2);
        }
        let shown = (self.length - self.first_shown).min(self.width);
        let column = cursor - self.first_shown;
        let has_scrolled = self.first_shown != old_first_shown;
        let first_changed =
            if has_scrolled { 0 } else { first_changed.saturating_sub(self.first_shown) };
        // Characters that didn't change are written only to move the cursor over them.
        let is_changed = has_scrolled || first_changed < shown || shown < self.shown;
        let mut position = old_column;
        if is_changed {
            position = self.write_from(position, first_changed.min(shown), shown, output);
            if shown < self.shown {
                output.extend([ERASE_TO_END]);
            }
        }
        self.write_from(position, column, column, output);
        self.shown = shown;
        self.cursor = cursor;
    }

    /// Moves from column `position` to `start` and writes what belongs before column `end`. Returns
    /// where that leaves the cursor.
    fn write_from(
        &self,
        position: usize,
        start: usize,
        end: usize,
        output: &mut impl Extend<u8>,
    ) -> usize {
        output.extend(core::iter::repeat_n(BACK, position.saturating_sub(start)));
        let first = self.first_shown + position.min(start);
        output.extend(self.line[first..self.first_shown + end].iter().copied());
        end
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use random::Random;

    /// A terminal with rows of [`COLUMNS`] characters that shows what the editor sends.
    struct Screen {
        rows: Vec<[u8; COLUMNS]>,
        column: usize,
    }

    impl Extend<u8> for Screen {
        fn extend<Bytes: IntoIterator<Item = u8>>(&mut self, bytes: Bytes) {
            for byte in bytes {
                let row = self.rows.last_mut().unwrap();
                match byte {
                    BACK => self.column = self.column.checked_sub(1).expect("left of the row"),
                    ERASE_TO_END => row[self.column..].fill(b' '),
                    NEW_LINE => {
                        self.rows.push([b' '; COLUMNS]);
                        self.column = 0;
                    }
                    b' '..=b'~' => {
                        row[self.column] = byte;
                        self.column += 1;
                        assert!(self.column < COLUMNS, "the last column was used");
                    }
                    _ => panic!("the editor sent {byte:#x}"),
                }
            }
        }
    }

    struct Session {
        editor: LineEditor,
        history: History,
        screen: Screen,
        prompt: usize,
    }

    impl Session {
        fn new(prompt: usize) -> Self {
            let mut screen = Screen { rows: vec![[b' '; COLUMNS]], column: 0 };
            screen.extend(std::iter::repeat_n(b'>', prompt));
            let mut editor = LineEditor::new();
            editor.start(screen.column, &mut screen);
            Self { editor, history: History::new(), screen, prompt }
        }

        fn press(&mut self, key: Key) -> Edit {
            self.editor.press(key, Some(&self.history), &mut self.screen)
        }

        fn type_text(&mut self, text: &str) {
            for byte in text.bytes() {
                assert_eq!(self.press(Key::Character(byte)), Edit::Continues);
            }
        }

        /// Compares the row with the line, and the place of the cursor.
        fn check(&self) {
            let editor = &self.editor;
            let row = self.screen.rows.last().unwrap();
            let end = (editor.first_shown + editor.width).min(editor.length);
            let mut expected = vec![b'>'; self.prompt];
            expected.extend(&editor.line()[editor.first_shown..end]);
            expected.resize(COLUMNS, b' ');
            assert_eq!(String::from_utf8_lossy(row), String::from_utf8_lossy(&expected));
            assert_eq!(self.screen.column, self.prompt + editor.cursor - editor.first_shown);
        }
    }

    #[test]
    fn typing_at_the_end_sends_only_the_characters() {
        let mut editor = LineEditor::new();
        let mut sent = Vec::new();
        editor.start(2, &mut sent);
        for byte in b"echo hi" {
            editor.press(Key::Character(*byte), None, &mut sent);
        }
        assert_eq!(editor.press(Key::Enter, None, &mut sent), Edit::Finished);
        assert_eq!(sent, b"echo hi\n");
        assert_eq!(editor.line(), b"echo hi");
    }

    #[test]
    fn a_character_deleted_at_the_end_is_erased() {
        let mut editor = LineEditor::new();
        let mut sent = Vec::new();
        editor.start(0, &mut sent);
        for key in [Key::Character(b'a'), Key::Character(b'b'), Key::Backspace] {
            editor.press(key, None, &mut sent);
        }
        assert_eq!(sent, [b'a', b'b', BACK, ERASE_TO_END]);
    }

    #[test]
    fn every_key_edits_the_line() {
        let mut session = Session::new(3);
        session.type_text("abcdef");
        let steps: [(Key, &str, usize); 13] = [
            (Key::Left, "abcdef", 5),
            (Key::Left, "abcdef", 4),
            (Key::Backspace, "abcef", 3),
            (Key::Delete, "abcf", 3),
            (Key::Character(b'X'), "abcXf", 4),
            (Key::Home, "abcXf", 0),
            (Key::Backspace, "abcXf", 0),
            (Key::Left, "abcXf", 0),
            (Key::Right, "abcXf", 1),
            (Key::DeleteToEnd, "a", 1),
            (Key::Right, "a", 1),
            (Key::Delete, "a", 1),
            (Key::DeleteToStart, "", 0),
        ];
        for (key, line, cursor) in steps {
            assert_eq!(session.press(key), Edit::Continues);
            assert_eq!((session.editor.line(), session.editor.cursor), (line.as_bytes(), cursor));
            session.check();
        }
    }

    #[test]
    fn end_of_input_counts_only_in_an_empty_line() {
        let mut session = Session::new(0);
        session.type_text("a");
        assert_eq!(session.press(Key::EndOfInput), Edit::Continues);
        session.press(Key::Backspace);
        assert_eq!(session.press(Key::EndOfInput), Edit::EndOfInput);
    }

    #[test]
    fn up_and_down_walk_through_the_history_and_back_to_the_draft() {
        let mut session = Session::new(2);
        session.history.add(b"first");
        session.history.add(b"the second one");
        session.type_text("dra");
        let steps: [(Key, &str); 7] = [
            (Key::Down, "dra"),
            (Key::Up, "the second one"),
            (Key::Up, "first"),
            (Key::Up, "first"),
            (Key::Down, "the second one"),
            (Key::Down, "dra"),
            (Key::Down, "dra"),
        ];
        for (key, line) in steps {
            session.press(key);
            assert_eq!(session.editor.line(), line.as_bytes());
            assert_eq!(session.editor.cursor, line.len());
            session.check();
        }
        let mut sent = Vec::new();
        session.editor.press(Key::Up, None, &mut sent);
        assert_eq!(sent, [], "a read without a history");
    }

    #[test]
    fn a_line_has_a_limit() {
        let mut session = Session::new(1);
        session.type_text(&"x".repeat(LINE_BYTES));
        session.press(Key::Character(b'y'));
        assert_eq!(session.editor.line(), [b'x'; LINE_BYTES]);
        session.check();
        session.press(Key::Home);
        session.check();
        session.press(Key::Character(b'y'));
        assert_eq!(session.editor.length, LINE_BYTES);
    }

    #[test]
    fn a_long_prompt_leaves_the_line_a_row_of_its_own() {
        let mut screen = Screen { rows: vec![[b' '; COLUMNS]], column: 0 };
        let mut editor = LineEditor::new();
        editor.start(COLUMNS - 1 - FEWEST_COLUMNS, &mut screen);
        assert_eq!((screen.rows.len(), editor.width), (1, FEWEST_COLUMNS));
        for column in [COLUMNS - FEWEST_COLUMNS, COLUMNS, 1000] {
            let rows = screen.rows.len();
            editor.start(column, &mut screen);
            assert_eq!((screen.rows.len(), editor.width), (rows + 1, COLUMNS - 1));
        }
    }

    /// Types a line with the cursor in the middle, and returns the editor and what it sends when the
    /// terminal gets other `columns`.
    fn resized(prompt: usize, text: &str, columns: usize) -> (LineEditor, String) {
        let mut editor = LineEditor::new();
        let mut sent = Vec::new();
        editor.start(prompt, &mut sent);
        text.bytes().for_each(|byte| {
            editor.press(Key::Character(byte), None, &mut sent);
        });
        editor.press(Key::Left, None, &mut sent);
        sent.clear();
        editor.resize(columns, &mut sent);
        (editor, String::from_utf8(sent).unwrap())
    }

    #[test]
    fn a_line_that_still_fits_is_shown_again_in_its_row() {
        let back = char::from(BACK);
        let erase = char::from(ERASE_TO_END);
        for columns in [40, COLUMNS, COLUMNS + 40] {
            let (editor, sent) = resized(2, "abc", columns);
            assert_eq!(sent, format!("{back}{back}abc{erase}{back}"), "{columns} columns");
            assert_eq!((editor.width, editor.columns), (columns - 3, columns));
        }
    }

    #[test]
    fn a_line_that_no_longer_fits_gets_a_row_of_its_own() {
        let text = "0123456789".repeat(5);
        for (prompt, columns) in [(2, 40), (30, 40), (30, 20)] {
            let (editor, sent) = resized(prompt, &text, columns);
            let (new_line, rest) = sent.split_at(1);
            assert_eq!(new_line.as_bytes(), [NEW_LINE]);
            assert_eq!(editor.width, columns - 1);
            assert_eq!(editor.line(), text.as_bytes());
            let mut screen = Screen { rows: vec![[b' '; COLUMNS]], column: 0 };
            screen.extend(rest.bytes());
            let shown = &text.as_bytes()[editor.first_shown..];
            assert!(shown.len() < columns, "the last column stays free");
            assert_eq!(&screen.rows[0][..shown.len()], shown);
            assert_eq!(screen.column, shown.len() - 1, "the cursor is before the last character");
        }
    }

    #[test]
    fn keys_go_on_after_any_change_of_size() {
        for seed in 1..200 {
            let mut random = Random::new(seed);
            let mut session = Session::new(random.below(20) as usize);
            for _ in 0..100 {
                match random.below(12) {
                    0 => {
                        let rows = session.screen.rows.len();
                        let columns = 2 + random.below(COLUMNS as u64 - 1) as usize;
                        session.editor.resize(columns, &mut session.screen);
                        if session.screen.rows.len() > rows {
                            session.prompt = 0;
                        }
                    }
                    1..=3 => drop(session.press(Key::Left)),
                    4 => drop(session.press(Key::Backspace)),
                    5 => drop(session.press(Key::End)),
                    _ => session.type_text("x"),
                }
                session.check();
                assert!(session.screen.column < session.editor.columns);
            }
        }
    }

    #[test]
    fn a_wiped_line_leaves_nothing_behind() {
        let mut session = Session::new(0);
        session.history.add(b"earlier");
        session.type_text("draft");
        session.press(Key::Up);
        session.type_text(" and more");
        session.editor.wipe();
        assert_eq!(session.editor.line(), b"");
        assert_eq!(session.editor.line, [0; LINE_BYTES]);
        assert_eq!(session.editor.draft, [0; LINE_BYTES]);
        assert_eq!(session.editor.draft_length, 0);
    }

    #[test]
    fn random_keys_keep_line_and_row_in_step() {
        for seed in 1..20 {
            let mut random = Random::new(seed);
            let mut session = Session::new(random.below(50) as usize);
            for number in 0..5 {
                session.history.add("line ".repeat(number * 9 + 1).as_bytes());
            }
            // The line without anything that concerns the screen.
            let mut model = Vec::new();
            let mut cursor = 0;
            for _ in 0..3000 {
                let key = match random.below(24) {
                    0..=11 => Key::Character(b' ' + random.below(95) as u8),
                    12 | 13 => Key::Backspace,
                    14 => Key::Delete,
                    15 | 16 => Key::Left,
                    17 => Key::Right,
                    18 => Key::Home,
                    19 => Key::End,
                    20 if random.below(20) == 0 => Key::DeleteToStart,
                    21 if random.below(20) == 0 => Key::DeleteToEnd,
                    22 if random.below(9) == 0 => Key::Up,
                    _ => Key::Down,
                };
                session.press(key);
                match key {
                    Key::Character(byte) if model.len() < LINE_BYTES => {
                        model.insert(cursor, byte);
                        cursor += 1;
                    }
                    Key::Backspace if cursor > 0 => {
                        cursor -= 1;
                        model.remove(cursor);
                    }
                    Key::Delete if cursor < model.len() => drop(model.remove(cursor)),
                    Key::Left => cursor = cursor.saturating_sub(1),
                    Key::Right => cursor = (cursor + 1).min(model.len()),
                    Key::Home => cursor = 0,
                    Key::End => cursor = model.len(),
                    Key::DeleteToStart => {
                        model.drain(..cursor);
                        cursor = 0;
                    }
                    Key::DeleteToEnd => model.truncate(cursor),
                    Key::Up | Key::Down => {
                        model = session.editor.line().to_vec();
                        cursor = session.editor.cursor;
                    }
                    _ => {}
                }
                assert_eq!((session.editor.line(), session.editor.cursor), (&model[..], cursor));
                session.check();
            }
        }
    }
}
