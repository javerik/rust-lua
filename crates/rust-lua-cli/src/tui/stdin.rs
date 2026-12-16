//! The `stdin>` prompt of the full-screen interface for `io.read`, `io.stdin:read`,
//! `io.lines()` and `debug.debug`.
//!
//! The Lua state's standard input is a callback (`Lua::set_stdin`). When Lua calls it, the
//! callback runs on the main thread inside the Lua call, switches the editor to the `stdin>`
//! prompt mode and blocks until Enter delivers the line plus `\n`, or Ctrl-D delivers EOF.
//! Every event is handled by [`handle_event`], which edits the buffer, echoes the submitted
//! line into the output pane, and leaves history untouched. The callback loop itself lives in
//! [`super`] because it needs the terminal to redraw while it waits; it does not touch the Lua
//! state.

use std::cell::RefCell;
use std::rc::Rc;

use ratatui::crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};

use super::editor::Editor;
use super::input::is_ctrl_c;
use super::output::{OutputBuffer, Style as OutputStyle};

/// The prompt shown in the editor while Lua reads standard input.
pub const PROMPT: &str = "stdin> ";

/// What one event did to the stdin prompt.
#[derive(Debug)]
pub enum StdinOutcome {
    /// Keep editing / waiting.
    Continue,
    /// Enter was pressed: the bytes of the line, including the final `\n`.
    Line(Vec<u8>),
    /// Ctrl-D (or an interrupt): end of input.
    Eof,
}

/// Handles one terminal event while the editor is in the `stdin>` prompt mode.
///
/// A submitted line is echoed into `output` as the terminal would show it (without the
/// prompt, which stays in the editor pane) and is not saved to the history.
pub fn handle_event(
    editor: &mut Editor,
    output: &Rc<RefCell<OutputBuffer>>,
    event: Event,
) -> StdinOutcome {
    match event {
        Event::Key(key) => {
            if key.kind == KeyEventKind::Release {
                return StdinOutcome::Continue;
            }
            if is_ctrl_c(&key)
                || (key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(key.code, KeyCode::Char('d' | 'D')))
            {
                return StdinOutcome::Eof;
            }
            let control = key.modifiers.contains(KeyModifiers::CONTROL);
            let alt = key.modifiers.contains(KeyModifiers::ALT);
            match key.code {
                KeyCode::Char(character) if !control && !alt => editor.insert_char(character),
                KeyCode::Char(_) if control || alt => {}
                KeyCode::Char(character) => editor.insert_char(character),
                KeyCode::Enter if alt => editor.insert_newline(),
                KeyCode::Enter => {
                    let text = editor.text();
                    output.borrow_mut().push_message(OutputStyle::Normal, &text);
                    let mut line = text.into_bytes();
                    line.push(b'\n');
                    return StdinOutcome::Line(line);
                }
                KeyCode::Tab if !control && !alt => editor.insert_str("  "),
                KeyCode::Backspace => editor.backspace(),
                KeyCode::Delete => editor.delete(),
                KeyCode::Left if control || alt => editor.word_left(),
                KeyCode::Left => editor.move_left(),
                KeyCode::Right if control || alt => editor.word_right(),
                KeyCode::Right => editor.move_right(),
                KeyCode::Home => editor.move_home(),
                KeyCode::End => editor.move_end(),
                KeyCode::Up => {
                    editor.move_up();
                }
                KeyCode::Down => {
                    editor.move_down();
                }
                _ => {}
            }
            StdinOutcome::Continue
        }
        Event::Paste(text) => {
            editor.insert_str(&text);
            StdinOutcome::Continue
        }
        Event::Mouse(_) | Event::Resize(_, _) | Event::FocusGained | Event::FocusLost => {
            StdinOutcome::Continue
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::{KeyEvent, MouseEvent};
    use rustyline::history::FileHistory;

    fn press(
        editor: &mut Editor,
        output: &Rc<RefCell<OutputBuffer>>,
        code: KeyCode,
    ) -> StdinOutcome {
        handle_event(
            editor,
            output,
            Event::Key(KeyEvent::new(code, KeyModifiers::empty())),
        )
    }

    #[test]
    fn enter_echoes_and_delivers_the_line_with_newline() {
        let mut editor = Editor::new(FileHistory::new());
        editor.begin_stdin_prompt();
        let output = Rc::new(RefCell::new(OutputBuffer::new()));
        for character in "42 rest".chars() {
            assert!(matches!(
                press(&mut editor, &output, KeyCode::Char(character)),
                StdinOutcome::Continue
            ));
        }
        match press(&mut editor, &output, KeyCode::Enter) {
            StdinOutcome::Line(line) => assert_eq!(line, b"42 rest\n"),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(output.borrow().line(0).unwrap().text(), "42 rest");
        assert!(editor.history_is_empty());
    }

    #[test]
    fn ctrl_d_and_ctrl_c_deliver_eof() {
        let mut editor = Editor::new(FileHistory::new());
        editor.begin_stdin_prompt();
        let output = Rc::new(RefCell::new(OutputBuffer::new()));
        editor.insert_str("partial");
        let eof = handle_event(
            &mut editor,
            &output,
            Event::Key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL)),
        );
        assert!(matches!(eof, StdinOutcome::Eof));
        let interrupt = handle_event(
            &mut editor,
            &output,
            Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
        );
        assert!(matches!(interrupt, StdinOutcome::Eof));
    }

    #[test]
    fn editing_keys_and_paste_work_without_history() {
        let mut editor = Editor::new(FileHistory::new());
        editor.begin_stdin_prompt();
        let output = Rc::new(RefCell::new(OutputBuffer::new()));
        handle_event(&mut editor, &output, Event::Paste("abc".into()));
        press(&mut editor, &output, KeyCode::Left);
        press(&mut editor, &output, KeyCode::Backspace);
        assert_eq!(editor.text(), "ac");
        press(&mut editor, &output, KeyCode::End);
        press(&mut editor, &output, KeyCode::Tab);
        assert_eq!(editor.text(), "ac  ");
        handle_event(
            &mut editor,
            &output,
            Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT)),
        );
        assert_eq!(editor.text(), "ac  \n");
        let _ = handle_event(
            &mut editor,
            &output,
            Event::Mouse(MouseEvent {
                kind: ratatui::crossterm::event::MouseEventKind::Moved,
                column: 0,
                row: 0,
                modifiers: KeyModifiers::empty(),
            }),
        );
    }
}
