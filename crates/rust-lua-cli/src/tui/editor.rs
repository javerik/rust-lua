//! The multi-line editor pane of the full-screen interface.
//!
//! The editor is a small purpose-built text buffer: lines of text, a cursor by line and
//! character, the editing keys of a terminal editor, the shared history file and syntax
//! highlighting from [`crate::highlight`]. The rendering itself lives in [`super::app`], which
//! turns the editor's lines and [`highlight`] ranges into ratatui spans and sets the cursor.

use std::ops::Range;

use ratatui::style::{Color, Modifier, Style};
use rustyline::history::{FileHistory, History, SearchDirection};

use crate::highlight::{Class, highlight};
use crate::session;

/// The text being edited and its cursor.
pub struct Editor {
    lines: Vec<String>,
    cursor_line: usize,
    /// The cursor position in characters within the line (not bytes).
    cursor_col: usize,
    history: FileHistory,
    /// The entry currently shown from the history, if any.
    history_index: Option<usize>,
    /// The text that was being edited before walking the history.
    draft: String,
    /// Whether the editor is currently asking for a line for `io.read`/`debug.debug`.
    stdin_prompt: bool,
}

impl Editor {
    /// An empty editor with the loaded history.
    pub fn new(history: FileHistory) -> Editor {
        Editor {
            lines: vec![String::new()],
            cursor_line: 0,
            cursor_col: 0,
            history,
            history_index: None,
            draft: String::new(),
            stdin_prompt: false,
        }
    }

    /// Whether the editor is in the `stdin>` prompt mode.
    pub fn is_stdin_prompt(&self) -> bool {
        self.stdin_prompt
    }

    /// Enters the `stdin>` prompt mode: the prompt and colors change and history
    /// navigation is off.
    pub fn begin_stdin_prompt(&mut self) {
        self.stdin_prompt = true;
        self.history_index = None;
        self.draft.clear();
    }

    /// Leaves the `stdin>` prompt mode.
    pub fn end_stdin_prompt(&mut self) {
        self.stdin_prompt = false;
    }

    /// Whether the shared history is empty (tests of the `stdin>` prompt).
    #[cfg(test)]
    pub fn history_is_empty(&self) -> bool {
        self.history.is_empty()
    }

    /// The full text, lines joined by `\n` (without a trailing newline).
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    /// Whether the editor holds nothing at all.
    pub fn is_empty(&self) -> bool {
        self.lines.len() == 1 && self.lines[0].is_empty()
    }

    /// The editor's lines, for rendering.
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// The cursor's zero-based line.
    pub fn cursor_line(&self) -> usize {
        self.cursor_line
    }

    /// The cursor's zero-based character column within its line.
    pub fn cursor_col(&self) -> usize {
        self.cursor_col
    }

    /// Empties the editor and forgets any history navigation.
    pub fn clear(&mut self) {
        self.lines = vec![String::new()];
        self.cursor_line = 0;
        self.cursor_col = 0;
        self.history_index = None;
        self.draft.clear();
    }

    /// Replaces the text with `text`, putting the cursor at its end.
    fn replace_text(&mut self, text: &str) {
        self.lines = text.split('\n').map(str::to_string).collect();
        if self.lines.is_empty() {
            self.lines.push(String::new());
        }
        let last = self.lines.len() - 1;
        self.cursor_line = last;
        self.cursor_col = self.lines[last].chars().count();
    }

    /// Inserts `character` at the cursor.
    pub fn insert_char(&mut self, character: char) {
        let byte = byte_index(&self.lines[self.cursor_line], self.cursor_col);
        self.lines[self.cursor_line].insert(byte, character);
        self.cursor_col += 1;
    }

    /// Inserts `text` at the cursor, splitting it on newlines.
    pub fn insert_str(&mut self, text: &str) {
        if text.contains('\n') {
            for character in text.chars() {
                if character == '\n' {
                    self.insert_newline();
                } else {
                    self.insert_char(character);
                }
            }
        } else {
            for character in text.chars() {
                self.insert_char(character);
            }
        }
    }

    /// Inserts a line break at the cursor and moves the cursor to the new line.
    pub fn insert_newline(&mut self) {
        let line = &mut self.lines[self.cursor_line];
        let byte = byte_index(line, self.cursor_col);
        let rest = line.split_off(byte);
        self.cursor_line += 1;
        self.lines.insert(self.cursor_line, rest);
        self.cursor_col = 0;
    }

    /// Deletes the character before the cursor, joining lines at a line start.
    pub fn backspace(&mut self) {
        if self.cursor_col > 0 {
            let line = &mut self.lines[self.cursor_line];
            let end = byte_index(line, self.cursor_col);
            let start = byte_index(line, self.cursor_col - 1);
            line.replace_range(start..end, "");
            self.cursor_col -= 1;
        } else if self.cursor_line > 0 {
            let line = self.lines.remove(self.cursor_line);
            self.cursor_line -= 1;
            let previous_len = self.lines[self.cursor_line].chars().count();
            self.lines[self.cursor_line].push_str(&line);
            self.cursor_col = previous_len;
        }
    }

    /// Deletes the character at the cursor, joining lines at a line end.
    pub fn delete(&mut self) {
        let line = &mut self.lines[self.cursor_line];
        let len = line.chars().count();
        if self.cursor_col < len {
            let start = byte_index(line, self.cursor_col);
            let end = byte_index(line, self.cursor_col + 1);
            line.replace_range(start..end, "");
        } else if self.cursor_line + 1 < self.lines.len() {
            let next = self.lines.remove(self.cursor_line + 1);
            self.lines[self.cursor_line].push_str(&next);
        }
    }

    /// Moves the cursor one character left, across lines.
    pub fn move_left(&mut self) {
        if self.cursor_col > 0 {
            self.cursor_col -= 1;
        } else if self.cursor_line > 0 {
            self.cursor_line -= 1;
            self.cursor_col = self.lines[self.cursor_line].chars().count();
        }
    }

    /// Moves the cursor one character right, across lines.
    pub fn move_right(&mut self) {
        let len = self.lines[self.cursor_line].chars().count();
        if self.cursor_col < len {
            self.cursor_col += 1;
        } else if self.cursor_line + 1 < self.lines.len() {
            self.cursor_line += 1;
            self.cursor_col = 0;
        }
    }

    /// Moves the cursor up one line, keeping the column where possible. Returns `false` when
    /// the cursor already was on the first line.
    pub fn move_up(&mut self) -> bool {
        if self.cursor_line == 0 {
            return false;
        }
        self.cursor_line -= 1;
        let len = self.lines[self.cursor_line].chars().count();
        self.cursor_col = self.cursor_col.min(len);
        true
    }

    /// Moves the cursor down one line, keeping the column where possible. Returns `false`
    /// when the cursor already was on the last line.
    pub fn move_down(&mut self) -> bool {
        if self.cursor_line + 1 >= self.lines.len() {
            return false;
        }
        self.cursor_line += 1;
        let len = self.lines[self.cursor_line].chars().count();
        self.cursor_col = self.cursor_col.min(len);
        true
    }

    /// Moves the cursor to the start of its line.
    pub fn move_home(&mut self) {
        self.cursor_col = 0;
    }

    /// Moves the cursor to the end of its line.
    pub fn move_end(&mut self) {
        self.cursor_col = self.lines[self.cursor_line].chars().count();
    }

    /// Moves the cursor to the very start of the text.
    pub fn move_start(&mut self) {
        self.cursor_line = 0;
        self.cursor_col = 0;
    }

    /// Moves the cursor to the very end of the text.
    pub fn move_bottom(&mut self) {
        self.cursor_line = self.lines.len() - 1;
        self.cursor_col = self.lines[self.cursor_line].chars().count();
    }

    /// Moves the cursor to the start of the previous word, across lines.
    pub fn word_left(&mut self) {
        if self.cursor_col == 0 {
            if self.cursor_line > 0 {
                self.cursor_line -= 1;
                self.cursor_col = self.lines[self.cursor_line].chars().count();
            }
            return;
        }
        let chars: Vec<char> = self.lines[self.cursor_line].chars().collect();
        let mut col = self.cursor_col;
        while col > 0 && !is_word_char(chars[col - 1]) {
            col -= 1;
        }
        while col > 0 && is_word_char(chars[col - 1]) {
            col -= 1;
        }
        self.cursor_col = col;
    }

    /// Moves the cursor to the end of the next word, across lines.
    pub fn word_right(&mut self) {
        let chars: Vec<char> = self.lines[self.cursor_line].chars().collect();
        let mut col = self.cursor_col;
        while col < chars.len() && is_word_char(chars[col]) {
            col += 1;
        }
        while col < chars.len() && !is_word_char(chars[col]) {
            col += 1;
        }
        if col == self.cursor_col && col == chars.len() && self.cursor_line + 1 < self.lines.len() {
            self.cursor_line += 1;
            self.cursor_col = 0;
        } else {
            self.cursor_col = col;
        }
    }

    /// Recalls the previous history entry, saving the current text as the draft when first
    /// walking up. Does nothing when there is no earlier entry.
    pub fn history_previous(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let index = match self.history_index {
            None => {
                self.draft = self.text();
                self.history.len() - 1
            }
            Some(0) => return,
            Some(index) => index - 1,
        };
        if let Ok(Some(result)) = self.history.get(index, SearchDirection::Forward) {
            let text = result.entry.into_owned();
            self.history_index = Some(index);
            self.replace_text(&text);
        }
    }

    /// Recalls the next history entry, or the saved draft after the last entry. Does nothing
    /// when the history is not being walked.
    pub fn history_next(&mut self) {
        let Some(index) = self.history_index else {
            return;
        };
        if index + 1 < self.history.len() {
            if let Ok(Some(result)) = self.history.get(index + 1, SearchDirection::Forward) {
                let text = result.entry.into_owned();
                self.history_index = Some(index + 1);
                self.replace_text(&text);
            }
        } else {
            self.history_index = None;
            let draft = std::mem::take(&mut self.draft);
            self.replace_text(&draft);
        }
    }

    /// Adds `text` to the history (unless empty, as `lua_saveline` does) and resets history
    /// navigation for the next chunk.
    pub fn save_history(&mut self, text: &str) {
        session::save_line(&mut self.history, text);
        self.history_index = None;
        self.draft.clear();
    }

    /// Writes the history to `file`, if it has one.
    pub fn persist_history(&mut self, file: &session::HistoryFile) {
        file.save(&mut self.history);
    }
}

fn is_word_char(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// The byte index of character column `col` in `line`, clamped to its length.
fn byte_index(line: &str, col: usize) -> usize {
    line.char_indices()
        .nth(col)
        .map_or(line.len(), |(index, _)| index)
}

/// The byte ranges of every line of `source`, classified by [`highlight`].
///
/// A token that spans lines (a long string or long comment) is split at the line breaks so
/// each range refers to bytes within one line, ready to slice that line.
pub fn highlighted_lines(source: &str) -> Vec<Vec<(Range<usize>, Class)>> {
    let mut starts = vec![0];
    for (index, byte) in source.bytes().enumerate() {
        if byte == b'\n' {
            starts.push(index + 1);
        }
    }
    let mut lines = vec![Vec::new(); starts.len()];
    for (range, class) in highlight(source) {
        let mut line = starts.partition_point(|&start| start <= range.start);
        line = line.saturating_sub(1);
        let mut position = range.start;
        while position < range.end && line < starts.len() {
            let line_start = starts[line];
            let line_end = starts
                .get(line + 1)
                .map_or(source.len(), |&next| next.saturating_sub(1));
            let end = range.end.min(line_end);
            if end > position {
                lines[line].push((position - line_start..end - line_start, class));
            }
            position = end;
            if position < range.end {
                line += 1;
                if let Some(&next_start) = starts.get(line) {
                    position = position.max(next_start);
                }
            }
        }
    }
    lines
}

/// Maps a highlighter class to a ratatui style.
pub fn class_style(class: Class) -> Style {
    match class {
        Class::Keyword => Style::new().fg(Color::Magenta).add_modifier(Modifier::BOLD),
        Class::String | Class::LongString => Style::new().fg(Color::Green),
        Class::Number => Style::new().fg(Color::Cyan),
        Class::Comment => Style::new().fg(Color::DarkGray),
        Class::Operator => Style::new().fg(Color::Yellow),
        Class::Identifier => Style::new(),
        Class::StdGlobal => Style::new().fg(Color::Blue),
        Class::Error => Style::new()
            .fg(Color::Red)
            .add_modifier(Modifier::UNDERLINED),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustyline::history::FileHistory;

    fn editor() -> Editor {
        Editor::new(FileHistory::new())
    }

    #[test]
    fn typing_and_editing_keys_change_the_buffer() {
        let mut editor = editor();
        editor.insert_str("local x = 1");
        editor.move_home();
        editor.word_right();
        editor.word_right();
        editor.insert_char('y');
        assert_eq!(editor.text(), "local x = y1");
        editor.backspace();
        assert_eq!(editor.text(), "local x = 1");
        editor.move_left();
        editor.move_left();
        editor.delete();
        assert_eq!(editor.text(), "local x  1");
        editor.move_end();
        editor.insert_char('!');
        assert_eq!(editor.text(), "local x  1!");
        editor.insert_newline();
        editor.insert_str("return x");
        assert_eq!(editor.text(), "local x  1!\nreturn x");
        assert_eq!((editor.cursor_line(), editor.cursor_col()), (1, 8));
        editor.move_home();
        editor.backspace();
        assert_eq!(editor.text(), "local x  1!return x");
    }

    #[test]
    fn tab_class_style_is_not_used_for_normal_text() {
        assert_eq!(class_style(Class::Identifier), Style::new());
    }

    #[test]
    fn history_walks_entries_and_restores_the_draft() {
        let mut editor = editor();
        editor.save_history("one");
        editor.save_history("two");
        editor.insert_str("draft");
        editor.history_previous();
        assert_eq!(editor.text(), "two");
        editor.history_previous();
        assert_eq!(editor.text(), "one");
        editor.history_previous();
        assert_eq!(editor.text(), "one");
        editor.history_next();
        assert_eq!(editor.text(), "two");
        editor.history_next();
        assert_eq!(editor.text(), "draft");
        editor.save_history("three");
        editor.history_previous();
        assert_eq!(editor.text(), "three");
    }

    #[test]
    fn highlights_are_split_at_line_breaks() {
        let source = "local x = [[a\nb]]\n-- c";
        let lines = highlighted_lines(source);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0][0], (0..5, Class::Keyword));
        let long_line0 = lines[0]
            .iter()
            .find(|(range, class)| *class == Class::LongString && range.start == 10)
            .unwrap();
        assert_eq!(&source[long_line0.0.start..long_line0.0.end], "[[a");
        assert_eq!(lines[1], vec![(0..3, Class::LongString)]);
        assert_eq!(&source[14..17], "b]]");
        assert_eq!(lines[2][0].1, Class::Comment);
    }

    #[test]
    fn utf8_cursor_positions_stay_on_char_boundaries() {
        let mut editor = editor();
        editor.insert_str("héllo");
        editor.move_home();
        editor.move_right();
        editor.delete();
        assert_eq!(editor.text(), "hllo");
        editor.move_home();
        editor.insert_char('é');
        assert_eq!(editor.text(), "éhllo");
    }
}
