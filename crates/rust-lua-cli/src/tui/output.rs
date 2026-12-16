//! The scrollable output pane of the full-screen interface.
//!
//! The pane captures everything the Lua state writes to its output and error sinks: `print`,
//! `io.write`, `io.stdout`, `io.stderr`, warnings and child-process output. Lines written to the
//! error sink, and the REPL's own errors and warnings, are kept in [`Style::Error`] so the pane
//! can show them in red.

use std::cell::RefCell;
use std::rc::Rc;

use crate::session::Messages;

/// How a piece of output is styled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    /// Ordinary standard output.
    Normal,
    /// An error or warning, shown in red.
    Error,
}

/// A run of text on a line with one style.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputSpan {
    /// The style of the span.
    pub style: Style,
    /// The text of the span.
    pub text: String,
}

/// One line of output.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutputLine {
    /// Styled pieces of the line, in order.
    pub spans: Vec<OutputSpan>,
}

impl OutputLine {
    /// The line as plain text, without styles.
    #[cfg(test)]
    pub fn text(&self) -> String {
        let mut text = String::new();
        for span in &self.spans {
            text.push_str(&span.text);
        }
        text
    }

    fn from_spans(spans: &[OutputSpan]) -> OutputLine {
        OutputLine {
            spans: spans.to_vec(),
        }
    }
}

/// The lines shown in the output pane.
///
/// Output arrives in arbitrary chunks, so a line stays open until its `\n` (or the end of the
/// session). A carriage return before a newline is ignored, as a terminal would treat it; tabs
/// become four spaces and other bytes that are not valid UTF-8 become the replacement character.
pub struct OutputBuffer {
    lines: Vec<OutputLine>,
    current: Vec<OutputSpan>,
    max_lines: usize,
}

impl OutputBuffer {
    /// An empty buffer.
    pub fn new() -> OutputBuffer {
        OutputBuffer {
            lines: Vec::new(),
            current: Vec::new(),
            // Keep memory bounded if a program prints without end; old lines fall off the top.
            max_lines: 10_000,
        }
    }

    /// Appends `text` in `style`, splitting it into lines.
    pub fn push_str(&mut self, style: Style, text: &str) {
        for character in text.chars() {
            match character {
                '\r' => {}
                '\n' => self.flush_line(),
                '\t' => {
                    for _ in 0..4 {
                        self.push_char(style, ' ');
                    }
                }
                _ => self.push_char(style, character),
            }
        }
    }

    /// Appends arbitrary bytes in `style`, decoding invalid UTF-8 lossily.
    pub fn push_bytes(&mut self, style: Style, bytes: &[u8]) {
        self.push_str(style, &String::from_utf8_lossy(bytes));
    }

    /// Appends one complete message as a line of its own, ending in a newline.
    pub fn push_message(&mut self, style: Style, message: &str) {
        self.push_str(style, message);
        self.push_str(style, "\n");
    }

    /// Removes every line.
    pub fn clear(&mut self) {
        self.lines.clear();
        self.current.clear();
    }

    /// The number of display lines, including an unfinished last line.
    pub fn line_count(&self) -> usize {
        self.lines.len() + usize::from(!self.current.is_empty())
    }

    /// The line at `index`, including the unfinished last line.
    pub fn line(&self, index: usize) -> Option<OutputLine> {
        if let Some(line) = self.lines.get(index) {
            Some(line.clone())
        } else if index == self.lines.len() && !self.current.is_empty() {
            Some(OutputLine::from_spans(&self.current))
        } else {
            None
        }
    }

    fn push_char(&mut self, style: Style, character: char) {
        if let Some(span) = self.current.last_mut()
            && span.style == style
        {
            span.text.push(character);
        } else {
            let mut text = String::new();
            text.push(character);
            self.current.push(OutputSpan { style, text });
        }
    }

    fn flush_line(&mut self) {
        let spans = std::mem::take(&mut self.current);
        self.lines.push(OutputLine { spans });
        if self.lines.len() > self.max_lines {
            let excess = self.lines.len() - self.max_lines;
            self.lines.drain(..excess);
        }
    }
}

impl Default for OutputBuffer {
    fn default() -> OutputBuffer {
        OutputBuffer::new()
    }
}

/// The [`Messages`] of the REPL core: errors and warnings of `session::submit`/`session::run`
/// go to the output buffer as red lines.
pub struct OutputMessages {
    output: Rc<RefCell<OutputBuffer>>,
}

impl OutputMessages {
    /// Sends messages to `output`.
    pub fn new(output: Rc<RefCell<OutputBuffer>>) -> OutputMessages {
        OutputMessages { output }
    }
}

impl Messages for OutputMessages {
    fn error(&mut self, message: &str) {
        self.output.borrow_mut().push_message(Style::Error, message);
    }

    fn warning(&mut self, message: &str) {
        self.output.borrow_mut().push_message(Style::Error, message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(buffer: &OutputBuffer) -> Vec<String> {
        (0..buffer.line_count())
            .map(|index| buffer.line(index).unwrap().text())
            .collect()
    }

    #[test]
    fn chunks_join_lines_and_newlines_finish_them() {
        let mut buffer = OutputBuffer::new();
        buffer.push_str(Style::Normal, "hello");
        assert_eq!(text(&buffer), ["hello"]);
        buffer.push_str(Style::Normal, ", world\nnext");
        assert_eq!(text(&buffer), ["hello, world", "next"]);
        buffer.push_str(Style::Normal, "\n");
        assert_eq!(text(&buffer), ["hello, world", "next"]);
        buffer.push_str(Style::Error, "boom\n");
        assert_eq!(text(&buffer), ["hello, world", "next", "boom"]);
        assert_eq!(buffer.line(2).unwrap().spans[0].style, Style::Error);
    }

    #[test]
    fn styles_split_a_partial_line_into_spans() {
        let mut buffer = OutputBuffer::new();
        buffer.push_str(Style::Normal, "out ");
        buffer.push_str(Style::Error, "err");
        buffer.push_str(Style::Normal, " tail\n");
        let line = buffer.line(0).unwrap();
        assert_eq!(line.text(), "out err tail");
        assert_eq!(
            line.spans.iter().map(|span| span.style).collect::<Vec<_>>(),
            [Style::Normal, Style::Error, Style::Normal]
        );
    }

    #[test]
    fn blank_lines_carriage_returns_and_tabs_are_handled() {
        let mut buffer = OutputBuffer::new();
        buffer.push_str(Style::Normal, "a\r\n\n\tb\n");
        assert_eq!(text(&buffer), ["a", "", "    b"]);
        buffer.push_bytes(Style::Normal, &[0xff, b'!', b'\n']);
        assert_eq!(text(&buffer), ["a", "", "    b", "\u{fffd}!"]);
    }

    #[test]
    fn clear_removes_every_line() {
        let mut buffer = OutputBuffer::new();
        buffer.push_str(Style::Normal, "one\ntwo");
        buffer.clear();
        assert_eq!(buffer.line_count(), 0);
        assert_eq!(text(&buffer), Vec::<String>::new());
        buffer.push_str(Style::Normal, "three\n");
        assert_eq!(text(&buffer), ["three"]);
    }

    #[test]
    fn old_lines_are_dropped_past_the_cap() {
        let mut buffer = OutputBuffer::new();
        buffer.max_lines = 2;
        buffer.push_str(Style::Normal, "1\n2\n3\n4\n");
        assert_eq!(text(&buffer), ["3", "4"]);
    }
}
