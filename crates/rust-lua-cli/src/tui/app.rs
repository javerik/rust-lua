//! The state machine and rendering of the full-screen interface.
//!
//! [`App`] owns the editor, the output buffer, the focus and the help overlay. It is driven by
//! synthetic or real crossterm events and renders through ratatui, so the tests can drive it
//! with [`App::handle_event`] and render it into a `TestBackend`.
//!
//! Evaluation is returned as [`Action::Evaluate`] rather than performed inside the key handler:
//! the main loop can then release its borrow of the shared UI before running Lua, so the output
//! sink may redraw while a long chunk runs. The inspector pane (#68) and the stdin prompt
//! (#69) extend [`App`] through the placeholder renderer and the editor mode.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use ratatui::Frame;
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind,
};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
use rust_lua::{Function, Lua};

use crate::session::{self, HistoryFile, Messages, Step};

use super::editor::{Editor, class_style, highlighted_lines};
use super::input::{Input, Received};
use super::inspector::Inspector;
use super::output::{OutputBuffer, OutputMessages, OutputSpan, Style as OutputStyle};
use super::stdin::{self, StdinOutcome};

/// Which pane receives the editing and navigation keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    /// The multi-line editor (the default).
    Editor,
    /// The scrollable output pane.
    Output,
    /// The inspector pane.
    Inspector,
}

/// What the main loop should do after a terminal event.
#[derive(Debug)]
pub enum Action {
    /// Nothing further: just redraw.
    None,
    /// Run this compiled chunk, then call [`App::finish_evaluation`].
    Evaluate(Function),
    /// Leave the interface.
    Quit,
}

/// The application state.
pub struct App {
    /// The captured standard output and error, shared with the Lua sinks.
    pub output: Rc<RefCell<OutputBuffer>>,
    /// The editor pane.
    pub editor: Editor,
    /// The history file shared with the plain REPL.
    history_file: HistoryFile,
    /// The input thread, absent in headless tests.
    input: Option<Input>,
    /// Which pane has the focus.
    pub focus: Focus,
    /// Whether the full help overlay is shown.
    pub help_visible: bool,
    /// Whether a chunk is running.
    pub running: bool,
    /// Whether the next submission tries `return <text>;` first (`session::submit`'s `first`).
    first: bool,
    /// The cached `_PROMPT` and `_PROMPT2`, refreshed whenever Lua is available.
    prompt_first: String,
    prompt_continue: String,
    /// The top visible line while scrolled back, or `None` to follow new output.
    pub output_scroll: Option<usize>,
    /// The height of the output pane's inner area, set while drawing.
    output_view_height: usize,
    /// The error of the last failed evaluation.
    pub last_error: Option<String>,
    /// The globals and last-error traceback pane.
    pub inspector: Inspector,
}

impl App {
    /// Builds the application from the shared output buffer, the history file, an optional
    /// input thread and a Lua state whose `_PROMPT` globals seed the prompt cache.
    pub fn new(
        output: Rc<RefCell<OutputBuffer>>,
        history_file: HistoryFile,
        input: Option<Input>,
        lua: &mut Lua,
    ) -> App {
        let history = history_file.load();
        let prompt_first = session::prompt(lua, true);
        let prompt_continue = session::prompt(lua, false);
        let mut inspector = Inspector::new();
        inspector.refresh(lua);
        App {
            output,
            editor: Editor::new(history),
            history_file,
            input,
            focus: Focus::Editor,
            help_visible: false,
            running: false,
            first: true,
            prompt_first,
            prompt_continue,
            output_scroll: None,
            output_view_height: 10,
            last_error: None,
            inspector,
        }
    }

    /// Refreshes the cached prompts from the Lua state.
    pub fn update_prompts(&mut self, lua: &mut Lua) {
        self.prompt_first = session::prompt(lua, true);
        self.prompt_continue = session::prompt(lua, false);
    }

    /// Marks a chunk as running and tells the input thread to turn Ctrl-C into an interrupt.
    pub fn start_evaluation(&mut self) {
        self.running = true;
        if let Some(input) = &self.input {
            input.set_running(true);
        }
    }

    /// Marks the running chunk as finished, so Ctrl-C clears the editor again, refreshes
    /// the prompts and the globals, and records the error (with its traceback) or clears the
    /// traceback after a successful evaluation.
    pub fn finish_evaluation(&mut self, lua: &mut Lua, error: Option<String>) {
        self.running = false;
        if let Some(input) = &self.input {
            input.set_running(false);
        }
        self.update_prompts(lua);
        if let Some(message) = error {
            self.last_error = Some(message.clone());
            self.inspector.set_error(&message);
        } else {
            self.last_error = None;
            self.inspector.clear_error();
        }
        self.inspector.refresh(lua);
    }

    /// Waits for the next terminal event, or times out after `timeout`.
    pub fn next_event(&self, timeout: Duration) -> Received {
        match &self.input {
            Some(input) => input.recv_timeout(timeout),
            None => Received::Timeout,
        }
    }

    /// Stops the input thread.
    pub fn stop(&mut self) {
        if let Some(input) = &mut self.input {
            input.stop();
        }
    }

    /// Switches the editor to the `stdin>` prompt mode for a Lua standard-input read.
    pub fn begin_stdin_prompt(&mut self) {
        self.editor.clear();
        self.editor.begin_stdin_prompt();
    }

    /// Leaves the `stdin>` prompt mode and clears the line buffer.
    pub fn end_stdin_prompt(&mut self) {
        self.editor.end_stdin_prompt();
        self.editor.clear();
    }

    /// Handles one terminal event while Lua is waiting in the `stdin>` prompt.
    pub fn handle_stdin_event(&mut self, event: Event) -> StdinOutcome {
        stdin::handle_event(&mut self.editor, &self.output, event)
    }

    /// Handles one terminal event. Key events are passed to [`App::handle_key`]; the mouse
    /// wheel scrolls the output pane and pasted text goes into the editor.
    pub fn handle_event(&mut self, event: Event, lua: &mut Lua) -> Action {
        match event {
            Event::Key(key) => {
                if key.kind == KeyEventKind::Release {
                    Action::None
                } else {
                    self.handle_key(key, lua)
                }
            }
            Event::Mouse(mouse) => {
                match mouse.kind {
                    MouseEventKind::ScrollUp => self.scroll_output(-3),
                    MouseEventKind::ScrollDown => self.scroll_output(3),
                    _ => {}
                }
                Action::None
            }
            Event::Paste(text) => {
                if self.focus == Focus::Editor && !self.help_visible {
                    self.editor.insert_str(&text);
                }
                Action::None
            }
            Event::Resize(_, _) | Event::FocusGained | Event::FocusLost => Action::None,
        }
    }

    /// Handles one key press and returns what the main loop should do next.
    pub fn handle_key(&mut self, key: KeyEvent, lua: &mut Lua) -> Action {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);

        if self.help_visible {
            if matches!(key.code, KeyCode::F(1) | KeyCode::Esc) {
                self.help_visible = false;
            }
            return Action::None;
        }

        match key.code {
            KeyCode::F(1) => {
                self.help_visible = true;
                return Action::None;
            }
            KeyCode::F(2) => {
                self.inspector.end_filter();
                self.focus = Focus::Output;
                return Action::None;
            }
            KeyCode::F(3) => {
                self.inspector.end_filter();
                self.focus = Focus::Inspector;
                return Action::None;
            }
            KeyCode::Esc => {
                self.inspector.end_filter();
                self.focus = Focus::Editor;
                return Action::None;
            }
            KeyCode::Char('l' | 'L') if control => {
                self.clear_output();
                return Action::None;
            }
            _ => {}
        }

        match self.focus {
            Focus::Output => {
                let page = self.output_view_height.max(1) as isize;
                match key.code {
                    KeyCode::Up => self.scroll_output(-1),
                    KeyCode::Down => self.scroll_output(1),
                    KeyCode::PageUp => self.scroll_output(-page),
                    KeyCode::PageDown => self.scroll_output(page),
                    KeyCode::Home => self.scroll_output(isize::MIN / 2),
                    KeyCode::End => self.scroll_output(isize::MAX / 2),
                    _ => {}
                }
                Action::None
            }
            Focus::Inspector => self.handle_inspector_key(key, control, alt, lua),
            Focus::Editor => self.handle_editor_key(key, control, alt, lua),
        }
    }

    fn handle_inspector_key(
        &mut self,
        key: KeyEvent,
        control: bool,
        alt: bool,
        lua: &mut Lua,
    ) -> Action {
        if self.inspector.is_filtering() {
            match key.code {
                KeyCode::Enter => {
                    self.inspector.end_filter();
                    return Action::None;
                }
                KeyCode::Backspace => {
                    self.inspector.pop_filter();
                    return Action::None;
                }
                KeyCode::Char(character) if !control && !alt => {
                    self.inspector.push_filter(character);
                    return Action::None;
                }
                _ => {}
            }
        }
        match key.code {
            KeyCode::Char('/') if !control && !alt => {
                self.inspector.begin_filter();
            }
            KeyCode::Enter => {
                self.inspector.toggle_selected(lua);
            }
            KeyCode::Right => {
                self.inspector.expand_selected(lua);
            }
            KeyCode::Left => {
                self.inspector.collapse_selected();
            }
            KeyCode::Up => {
                self.inspector.move_selection(-1);
            }
            KeyCode::Down => {
                self.inspector.move_selection(1);
            }
            KeyCode::PageUp => {
                let page = self.inspector.view_height().max(1) as isize;
                self.inspector.move_selection(-page);
            }
            KeyCode::PageDown => {
                let page = self.inspector.view_height().max(1) as isize;
                self.inspector.move_selection(page);
            }
            KeyCode::Home => {
                let selected = self.inspector.selected() as isize;
                self.inspector.move_selection(-selected);
            }
            KeyCode::End => {
                let selected = self.inspector.selected() as isize;
                let rows = self.inspector.rows().len() as isize;
                self.inspector.move_selection(rows - selected);
            }
            _ => {}
        }
        Action::None
    }

    fn handle_editor_key(
        &mut self,
        key: KeyEvent,
        control: bool,
        alt: bool,
        lua: &mut Lua,
    ) -> Action {
        match key.code {
            KeyCode::Char(character) if control => match character {
                'c' | 'C' => {
                    self.editor.clear();
                    self.first = true;
                    Action::None
                }
                'd' | 'D' => {
                    if self.editor.is_empty() {
                        Action::Quit
                    } else {
                        self.editor.delete();
                        Action::None
                    }
                }
                'p' | 'P' => {
                    self.editor.history_previous();
                    Action::None
                }
                'n' | 'N' => {
                    self.editor.history_next();
                    Action::None
                }
                'a' | 'A' => {
                    self.editor.move_home();
                    Action::None
                }
                'e' | 'E' => {
                    self.editor.move_end();
                    Action::None
                }
                _ => Action::None,
            },
            KeyCode::Char(_) if alt => Action::None,
            KeyCode::Char(character) => {
                self.editor.insert_char(character);
                Action::None
            }
            KeyCode::Enter if alt => {
                self.editor.insert_newline();
                Action::None
            }
            KeyCode::Enter => self.submit(lua),
            KeyCode::Tab if !alt && !control => {
                self.editor.insert_str("  ");
                Action::None
            }
            KeyCode::Backspace => {
                self.editor.backspace();
                Action::None
            }
            KeyCode::Delete => {
                self.editor.delete();
                Action::None
            }
            KeyCode::Home => {
                if control {
                    self.editor.move_start();
                } else {
                    self.editor.move_home();
                }
                Action::None
            }
            KeyCode::End => {
                if control {
                    self.editor.move_bottom();
                } else {
                    self.editor.move_end();
                }
                Action::None
            }
            KeyCode::Left => {
                if control || alt {
                    self.editor.word_left();
                } else {
                    self.editor.move_left();
                }
                Action::None
            }
            KeyCode::Right => {
                if control || alt {
                    self.editor.word_right();
                } else {
                    self.editor.move_right();
                }
                Action::None
            }
            KeyCode::Up => {
                if !self.editor.move_up() {
                    self.editor.history_previous();
                }
                Action::None
            }
            KeyCode::Down => {
                if !self.editor.move_down() {
                    self.editor.history_next();
                }
                Action::None
            }
            KeyCode::PageUp => {
                let page = self.output_view_height.max(1) as isize;
                self.scroll_output(-page);
                Action::None
            }
            KeyCode::PageDown => {
                let page = self.output_view_height.max(1) as isize;
                self.scroll_output(page);
                Action::None
            }
            _ => Action::None,
        }
    }

    /// Submits the editor text through the shared REPL core.
    fn submit(&mut self, lua: &mut Lua) -> Action {
        let text = self.editor.text();
        if text.is_empty() {
            return Action::None;
        }
        let mut messages = OutputMessages::new(Rc::clone(&self.output));
        match session::submit(lua, &text, self.first, &mut messages) {
            Step::Incomplete(_) => {
                self.first = false;
                // Enter on an incomplete chunk continues on a new line, like the REPL.
                self.editor.insert_newline();
                self.update_prompts(lua);
                Action::None
            }
            Step::Ready(function) => {
                self.editor.save_history(&text);
                self.persist_history();
                self.editor.clear();
                self.first = true;
                self.update_prompts(lua);
                Action::Evaluate(function)
            }
            Step::Error(error) => {
                self.editor.save_history(&text);
                self.persist_history();
                self.editor.clear();
                self.first = true;
                let message = error.to_string();
                messages.error(&message);
                self.last_error = Some(message.clone());
                self.inspector.set_error(&message);
                self.update_prompts(lua);
                Action::None
            }
        }
    }

    fn persist_history(&mut self) {
        self.editor.persist_history(&self.history_file);
    }

    /// Clears the output pane and resets its scroll position.
    pub fn clear_output(&mut self) {
        self.output.borrow_mut().clear();
        self.output_scroll = None;
    }

    /// Scrolls the output by `delta` lines; a negative value scrolls up. Scrolling down to the
    /// bottom returns to following new output.
    pub fn scroll_output(&mut self, delta: isize) {
        let total = self.output.borrow().line_count();
        let height = self.output_view_height.max(1);
        let max_top = total.saturating_sub(height);
        let current = self.output_scroll.unwrap_or(max_top);
        let next = (current as isize).saturating_add(delta);
        let next = next.clamp(0, max_top as isize) as usize;
        self.output_scroll = if next >= max_top { None } else { Some(next) };
    }

    /// Draws the whole interface into `frame`.
    pub fn draw(&mut self, frame: &mut Frame) {
        let area = frame.area();
        if self.help_visible {
            frame.render_widget(Clear, area);
            self.draw_help_overlay(frame, area);
            return;
        }
        if area.height == 0 || area.width == 0 {
            return;
        }
        let rows = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).split(area);
        let main = rows[0];
        let bar = rows[1];

        let show_inspector = main.width >= 80;
        let columns = if show_inspector {
            Layout::horizontal([Constraint::Percentage(60), Constraint::Percentage(40)])
                .split(main)
                .to_vec()
        } else {
            vec![main]
        };
        let left = columns[0];
        let inspector_area = columns.get(1).copied();

        let editor_height = if left.height <= 2 {
            left.height
        } else {
            (left.height / 3).clamp(3, 8).min(left.height - 1)
        };
        let split = Layout::vertical([
            Constraint::Min(left.height.saturating_sub(editor_height).max(1)),
            Constraint::Length(editor_height),
        ])
        .split(left);
        let (output_area, editor_area) = (split[0], split[1]);

        self.draw_output(frame, output_area);
        self.draw_editor(frame, editor_area);
        if let Some(area) = inspector_area {
            self.draw_inspector(frame, area);
        }
        self.draw_help_bar(frame, bar);
    }

    fn draw_output(&mut self, frame: &mut Frame, area: Rect) {
        let block = Block::bordered()
            .title(if self.running {
                " Output (running…) "
            } else {
                " Output "
            })
            .border_style(self.border_style(Focus::Output));
        let inner = block.inner(area);
        let height = inner.height as usize;
        self.output_view_height = height.max(1);

        let total = self.output.borrow().line_count();
        let max_top = total.saturating_sub(height);
        let top = self.output_scroll.map_or(max_top, |top| top.min(max_top));
        if top >= max_top {
            self.output_scroll = None;
        }
        let end = (top + height).min(total);
        let lines: Vec<Line> = {
            let output = self.output.borrow();
            (top..end)
                .filter_map(|index| output.line(index))
                .map(|line| Line::from(render_spans(&line.spans)))
                .collect()
        };
        frame.render_widget(Paragraph::new(Text::from(lines)).block(block), area);
    }

    fn draw_editor(&mut self, frame: &mut Frame, area: Rect) {
        let block = Block::bordered()
            .title(" Editor ")
            .border_style(self.border_style(Focus::Editor));
        let inner = block.inner(area);
        frame.render_widget(block, area);

        let stdin_mode = self.editor.is_stdin_prompt();
        let source = self.editor.text();
        let highlighted = if stdin_mode {
            Vec::new()
        } else {
            highlighted_lines(&source)
        };
        let cursor_line = self.editor.cursor_line();
        let inner_height = inner.height as usize;
        let top = if inner_height > 0 && cursor_line >= inner_height {
            cursor_line + 1 - inner_height
        } else {
            0
        };
        let mut lines = Vec::new();
        for (index, text) in self.editor.lines().iter().enumerate().skip(top) {
            if lines.len() >= inner_height {
                break;
            }
            let prompt = if stdin_mode {
                stdin::PROMPT
            } else if index == 0 {
                self.prompt_first.as_str()
            } else {
                self.prompt_continue.as_str()
            };
            let mut spans = vec![Span::styled(
                prompt.to_string(),
                Style::new().fg(Color::Cyan),
            )];
            let mut position = 0;
            if let Some(tokens) = highlighted.get(index) {
                for (range, class) in tokens {
                    if range.start > position
                        && let Some(gap) = text.get(position..range.start)
                    {
                        spans.push(Span::raw(gap.to_string()));
                    }
                    if let Some(token) = text.get(range.clone()) {
                        spans.push(Span::styled(token.to_string(), class_style(*class)));
                    }
                    position = range.end;
                }
            }
            if let Some(rest) = text.get(position..) {
                spans.push(Span::raw(rest.to_string()));
            }
            lines.push(Line::from(spans));
        }
        frame.render_widget(Paragraph::new(Text::from(lines)), inner);

        if inner.width > 0 && inner.height > 0 && cursor_line >= top {
            let row = cursor_line - top;
            if row < inner_height {
                let prompt = if stdin_mode {
                    stdin::PROMPT
                } else if cursor_line == 0 {
                    self.prompt_first.as_str()
                } else {
                    self.prompt_continue.as_str()
                };
                let gutter = prompt.chars().count();
                let x = inner.x + (gutter + self.editor.cursor_col()) as u16;
                let x = x.min(inner.x + inner.width - 1);
                frame.set_cursor_position((x, inner.y + row as u16));
            }
        }
    }

    fn draw_inspector(&mut self, frame: &mut Frame, area: Rect) {
        let title = if !self.inspector.filter().is_empty() || self.inspector.is_filtering() {
            format!(" Inspector - filter: /{} ", self.inspector.filter())
        } else {
            " Inspector ".to_string()
        };
        let block = Block::bordered()
            .title(title)
            .border_style(self.border_style(Focus::Inspector));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let traceback = self.inspector.traceback().to_vec();
        let (globals_area, traceback_area) = if !traceback.is_empty() && inner.height >= 2 {
            let height = (traceback.len() as u16 + 1)
                .min(inner.height.saturating_sub(1))
                .max(1);
            let split =
                Layout::vertical([Constraint::Min(1), Constraint::Length(height)]).split(inner);
            (split[0], Some(split[1]))
        } else {
            (inner, None)
        };
        self.inspector.set_view_height(globals_area.height as usize);

        let height = globals_area.height as usize;
        let rows = self.inspector.rows();
        let selected = self.inspector.selected();
        let top = if height > 0 && selected >= height {
            selected + 1 - height
        } else {
            0
        };
        let end = (top + height).min(rows.len());
        let lines: Vec<Line> = rows[top..end]
            .iter()
            .enumerate()
            .map(|(offset, row)| {
                let index = top + offset;
                let style = if index == selected {
                    Style::new()
                        .bg(Color::Blue)
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD)
                } else if row.sentinel {
                    Style::new().fg(Color::DarkGray)
                } else if row.cyclic {
                    Style::new().fg(Color::Magenta)
                } else {
                    Style::new()
                };
                Line::styled(row.text.clone(), style)
            })
            .collect();
        frame.render_widget(Paragraph::new(Text::from(lines)), globals_area);

        if let Some(traceback_area) = traceback_area {
            let mut lines = vec![Line::styled(
                "Last error traceback",
                Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
            )];
            let visible = (traceback_area.height as usize).saturating_sub(1);
            for frame_line in traceback.iter().take(visible) {
                lines.push(Line::styled(
                    format!("  {frame_line}"),
                    Style::new().fg(Color::Red),
                ));
            }
            frame.render_widget(Paragraph::new(Text::from(lines)), traceback_area);
        }
    }

    fn draw_help_bar(&mut self, frame: &mut Frame, area: Rect) {
        let text = if self.editor.is_stdin_prompt() {
            "stdin> Enter send line  Ctrl-D EOF  Ctrl-C interrupt".to_string()
        } else if self.running {
            "running…   Ctrl-C interrupt   F1 help".to_string()
        } else {
            match self.focus {
                Focus::Editor => {
                    "Enter run  Alt-Enter newline  Ctrl-P/N history  Tab indent  Ctrl-C clear  \
                     Ctrl-D quit  F1 help  F2 output  F3 inspector  Ctrl-L clear"
                        .to_string()
                }
                Focus::Output => {
                    "PageUp/PageDown scroll  Wheel scroll  Esc editor  F1 help  F3 inspector  \
                     Ctrl-L clear"
                        .to_string()
                }
                Focus::Inspector => {
                    "/ filter  Enter/Right/Left expand/collapse  Up/Down/PageUp/PageDown navigate  \
                     Esc editor  F1 help  F2 output  Ctrl-L clear"
                        .to_string()
                }
            }
        };
        let style = if self.running {
            Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(Color::DarkGray)
        };
        frame.render_widget(Paragraph::new(Line::styled(text, style)), area);
    }

    fn draw_help_overlay(&mut self, frame: &mut Frame, area: Rect) {
        let block = Block::bordered().title(" Help - key bindings ");
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let lines = vec![
            Line::styled(
                "Global",
                Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            ),
            Line::from("  F1                Toggle this help overlay"),
            Line::from("  F2 / F3           Focus the output / inspector pane"),
            Line::from("  Esc               Return to the editor"),
            Line::from("  Ctrl-L            Clear the output pane"),
            Line::from("  Ctrl-C            Interrupt running code; clear the editor when idle"),
            Line::from("  Ctrl-D            Quit when the editor is empty"),
            Line::styled(
                "Editor",
                Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            ),
            Line::from("  Enter             Run the chunk; continue on a new line when incomplete"),
            Line::from("  Alt-Enter         Insert a newline"),
            Line::from("  Up / Down         Move; at the first/last line walk the history"),
            Line::from("  Ctrl-P / Ctrl-N   Walk the history"),
            Line::from("  Home / End        Start / end of line (with Ctrl: of the text)"),
            Line::from("  Ctrl/Alt-Left/Right  Move by word"),
            Line::from("  Tab               Insert two spaces"),
            Line::from("  Backspace/Delete  Delete around the cursor"),
            Line::styled(
                "Output",
                Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            ),
            Line::from("  PageUp/PageDown   Scroll one page; Up/Down and mouse wheel scroll lines"),
            Line::styled(
                "Inspector",
                Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            ),
            Line::from("  F3                Focus the globals and last-error traceback pane"),
            Line::from("  Up/Down/PageUp/PageDown  Move the selection"),
            Line::from("  Enter / Right     Expand or collapse the selected table"),
            Line::from("  Left              Collapse, or move to the parent"),
            Line::from("  /                 Filter the entries by substring"),
        ];
        frame.render_widget(
            Paragraph::new(Text::from(lines))
                .wrap(Wrap { trim: false })
                .block(Block::default()),
            inner,
        );
    }

    fn border_style(&self, pane: Focus) -> Style {
        if self.focus == pane {
            Style::new().fg(Color::Yellow)
        } else {
            Style::new()
        }
    }
}

fn render_spans(spans: &[OutputSpan]) -> Vec<Span<'static>> {
    spans
        .iter()
        .map(|span| {
            let style = match span.style {
                OutputStyle::Normal => Style::new(),
                OutputStyle::Error => Style::new().fg(Color::Red),
            };
            Span::styled(span.text.clone(), style)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::Interrupts;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::{KeyEvent, MouseEvent};
    use ratatui::layout::Position;

    fn setup() -> (App, Lua, Interrupts) {
        let mut lua = Lua::new();
        let output = Rc::new(RefCell::new(OutputBuffer::new()));
        let stdout = Rc::clone(&output);
        lua.set_stdout(move |bytes| stdout.borrow_mut().push_bytes(OutputStyle::Normal, bytes));
        let stderr = Rc::clone(&output);
        lua.set_stderr(move |bytes| stderr.borrow_mut().push_bytes(OutputStyle::Error, bytes));
        let app = App::new(output, HistoryFile::memory(), None, &mut lua);
        let interrupts = Interrupts::install(&lua);
        (app, lua, interrupts)
    }

    fn key(code: KeyCode, modifiers: KeyModifiers) -> Event {
        Event::Key(KeyEvent::new(code, modifiers))
    }

    fn press(app: &mut App, lua: &mut Lua, code: KeyCode) -> Action {
        app.handle_event(key(code, KeyModifiers::empty()), lua)
    }

    fn press_mod(app: &mut App, lua: &mut Lua, code: KeyCode, modifiers: KeyModifiers) -> Action {
        app.handle_event(key(code, modifiers), lua)
    }

    fn type_text(app: &mut App, lua: &mut Lua, text: &str) {
        for character in text.chars() {
            press(app, lua, KeyCode::Char(character));
        }
    }

    fn evaluate(app: &mut App, lua: &mut Lua, interrupts: &Interrupts, action: Action) {
        if let Action::Evaluate(function) = action {
            app.start_evaluation();
            let mut messages = OutputMessages::new(Rc::clone(&app.output));
            let error = session::run(lua, interrupts, &function, &mut messages);
            app.finish_evaluation(lua, error);
        }
    }

    fn output_text(app: &App) -> String {
        let output = app.output.borrow();
        let mut lines = Vec::new();
        for index in 0..output.line_count() {
            lines.push(output.line(index).unwrap().text());
        }
        lines.join("\n")
    }

    fn render_inspector(app: &mut App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        let buffer = terminal.backend().buffer();
        let mut text = String::new();
        for row in 0..30 {
            for column in 60..100 {
                text.push_str(
                    buffer
                        .cell(Position::new(column, row))
                        .map_or(" ", |cell| cell.symbol()),
                );
            }
            text.push('\n');
        }
        text
    }

    fn render(app: &mut App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        let buffer = terminal.backend().buffer();
        let mut text = String::new();
        for row in 0..height {
            for column in 0..width {
                text.push_str(
                    buffer
                        .cell(Position::new(column, row))
                        .map_or(" ", |cell| cell.symbol()),
                );
            }
            text.push('\n');
        }
        text
    }

    #[test]
    fn enter_submits_and_evaluates_a_complete_chunk() {
        let (mut app, mut lua, interrupts) = setup();
        type_text(&mut app, &mut lua, "1 + 1");
        assert_eq!(app.editor.text(), "1 + 1");
        let action = press(&mut app, &mut lua, KeyCode::Enter);
        assert!(matches!(action, Action::Evaluate(_)));
        assert!(app.editor.is_empty());
        evaluate(&mut app, &mut lua, &interrupts, action);
        assert_eq!(output_text(&app), "2");
        assert!(app.last_error.is_none());
    }

    #[test]
    fn enter_continues_an_incomplete_chunk_on_a_new_line() {
        let (mut app, mut lua, interrupts) = setup();
        type_text(&mut app, &mut lua, "for i = 1, 2 do");
        let action = press(&mut app, &mut lua, KeyCode::Enter);
        assert!(matches!(action, Action::None));
        assert_eq!(app.editor.text(), "for i = 1, 2 do\n");
        type_text(&mut app, &mut lua, "print(i)");
        assert!(matches!(
            press(&mut app, &mut lua, KeyCode::Enter),
            Action::None
        ));
        type_text(&mut app, &mut lua, "end");
        let action = press(&mut app, &mut lua, KeyCode::Enter);
        assert!(matches!(action, Action::Evaluate(_)));
        evaluate(&mut app, &mut lua, &interrupts, action);
        assert_eq!(output_text(&app), "1\n2");
    }

    #[test]
    fn alt_enter_always_inserts_a_newline() {
        let (mut app, mut lua, _) = setup();
        type_text(&mut app, &mut lua, "x = 1");
        press_mod(&mut app, &mut lua, KeyCode::Enter, KeyModifiers::ALT);
        assert_eq!(app.editor.text(), "x = 1\n");
        assert!(matches!(
            press(&mut app, &mut lua, KeyCode::Enter),
            Action::Evaluate(_)
        ));
    }

    #[test]
    fn history_is_walked_with_up_down_and_ctrl_p_n() {
        let (mut app, mut lua, interrupts) = setup();
        for line in ["x = 1", "x = x + 1"] {
            type_text(&mut app, &mut lua, line);
            let action = press(&mut app, &mut lua, KeyCode::Enter);
            evaluate(&mut app, &mut lua, &interrupts, action);
        }
        type_text(&mut app, &mut lua, "draft");
        press(&mut app, &mut lua, KeyCode::Up);
        assert_eq!(app.editor.text(), "x = x + 1");
        press(&mut app, &mut lua, KeyCode::Up);
        assert_eq!(app.editor.text(), "x = 1");
        press(&mut app, &mut lua, KeyCode::Down);
        assert_eq!(app.editor.text(), "x = x + 1");
        press(&mut app, &mut lua, KeyCode::Down);
        assert_eq!(app.editor.text(), "draft");
        press_mod(
            &mut app,
            &mut lua,
            KeyCode::Char('p'),
            KeyModifiers::CONTROL,
        );
        assert_eq!(app.editor.text(), "x = x + 1");
        press_mod(
            &mut app,
            &mut lua,
            KeyCode::Char('n'),
            KeyModifiers::CONTROL,
        );
        assert_eq!(app.editor.text(), "draft");
    }

    #[test]
    fn ctrl_c_clears_idle_editor_and_ctrl_d_quits_only_when_empty() {
        let (mut app, mut lua, _) = setup();
        type_text(&mut app, &mut lua, "abc");
        assert!(matches!(
            press_mod(
                &mut app,
                &mut lua,
                KeyCode::Char('c'),
                KeyModifiers::CONTROL
            ),
            Action::None
        ));
        assert!(app.editor.is_empty());
        assert!(matches!(
            press_mod(
                &mut app,
                &mut lua,
                KeyCode::Char('d'),
                KeyModifiers::CONTROL
            ),
            Action::Quit
        ));
        type_text(&mut app, &mut lua, "a");
        assert!(matches!(
            press_mod(
                &mut app,
                &mut lua,
                KeyCode::Char('d'),
                KeyModifiers::CONTROL
            ),
            Action::None
        ));
    }

    #[test]
    fn output_scrolls_by_page_wheel_and_ctrl_l_clears() {
        let (mut app, mut lua, _) = setup();
        {
            let mut output = app.output.borrow_mut();
            for index in 1..=40 {
                output.push_message(OutputStyle::Normal, &format!("line {index}"));
            }
        }
        let _ = render(&mut app, 100, 24);
        let height = app.output_view_height;
        assert!(height > 0);
        press(&mut app, &mut lua, KeyCode::F(2));
        assert_eq!(app.focus, Focus::Output);
        press(&mut app, &mut lua, KeyCode::PageUp);
        assert!(app.output_scroll.is_some());
        let scrolled = render(&mut app, 100, 24);
        assert!(scrolled.contains("line 1") || scrolled.contains("line"));
        assert!(!scrolled.contains("line 40"));
        press(&mut app, &mut lua, KeyCode::PageDown);
        assert_eq!(app.output_scroll, None);
        assert!(render(&mut app, 100, 24).contains("line 40"));

        app.handle_event(
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: 0,
                row: 0,
                modifiers: KeyModifiers::empty(),
            }),
            &mut lua,
        );
        assert!(app.output_scroll.is_some());
        press_mod(
            &mut app,
            &mut lua,
            KeyCode::Char('l'),
            KeyModifiers::CONTROL,
        );
        assert_eq!(output_text(&app), "");
        assert_eq!(app.output_scroll, None);
    }

    #[test]
    fn help_focus_and_small_terminals_render_the_panes() {
        let (mut app, mut lua, _) = setup();
        type_text(&mut app, &mut lua, "x = 1");
        let large = render(&mut app, 100, 30);
        assert!(large.contains("Output"));
        assert!(large.contains("Editor"));
        assert!(large.contains("Inspector"));
        assert!(large.contains("> x = 1"));
        assert!(large.contains("F1 help"));

        press(&mut app, &mut lua, KeyCode::F(3));
        assert_eq!(app.focus, Focus::Inspector);
        press(&mut app, &mut lua, KeyCode::F(2));
        assert_eq!(app.focus, Focus::Output);
        press(&mut app, &mut lua, KeyCode::Esc);
        assert_eq!(app.focus, Focus::Editor);

        press(&mut app, &mut lua, KeyCode::F(1));
        assert!(app.help_visible);
        let help = render(&mut app, 100, 30);
        assert!(help.contains("Help - key bindings"));
        assert!(help.contains("Toggle this help overlay"));
        press(&mut app, &mut lua, KeyCode::F(1));
        assert!(!app.help_visible);

        let small = render(&mut app, 60, 20);
        assert!(small.contains("Output"));
        assert!(small.contains("Editor"));
        assert!(!small.contains("Inspector"));
    }

    #[test]
    fn errors_and_warnings_are_red_and_commands_evaluate() {
        let (mut app, mut lua, interrupts) = setup();
        type_text(&mut app, &mut lua, "local x = 1");
        let action = press(&mut app, &mut lua, KeyCode::Enter);
        assert!(matches!(action, Action::Evaluate(_)));
        evaluate(&mut app, &mut lua, &interrupts, action);
        assert!(output_text(&app).contains("warning: locals do not survive across lines"));

        type_text(&mut app, &mut lua, "error('boom')");
        let action = press(&mut app, &mut lua, KeyCode::Enter);
        evaluate(&mut app, &mut lua, &interrupts, action);
        let text = output_text(&app);
        assert!(text.contains("stdin:1: boom"));
        assert!(text.contains("stack traceback:"));
        let error_style = app
            .output
            .borrow()
            .line(1)
            .unwrap()
            .spans
            .iter()
            .any(|span| span.style == OutputStyle::Error);
        assert!(error_style);

        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        let buffer = terminal.backend().buffer();
        let mut found_red = false;
        for row in 0..30 {
            for column in 0..100 {
                if let Some(cell) = buffer.cell(Position::new(column, row))
                    && cell.symbol() == "b"
                    && cell.fg == Color::Red
                {
                    found_red = true;
                }
            }
        }
        assert!(found_red);
    }

    #[test]
    fn running_indicator_and_negative_edit_keys_behave() {
        let (mut app, mut lua, interrupts) = setup();
        app.start_evaluation();
        assert!(render(&mut app, 100, 24).contains("running…"));
        app.finish_evaluation(&mut lua, None);
        assert!(!render(&mut app, 100, 24).contains("running…"));

        type_text(&mut app, &mut lua, "local x = 1");
        press_mod(&mut app, &mut lua, KeyCode::Enter, KeyModifiers::empty());
        let action = app.handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()),
            &mut lua,
        );
        if let Action::Evaluate(function) = action {
            evaluate(&mut app, &mut lua, &interrupts, Action::Evaluate(function));
        }
        // Editing keys on a fresh line: Home, End, word moves, tab, delete.
        type_text(&mut app, &mut lua, "ab cd");
        press(&mut app, &mut lua, KeyCode::Home);
        press(&mut app, &mut lua, KeyCode::End);
        press_mod(&mut app, &mut lua, KeyCode::Left, KeyModifiers::CONTROL);
        press_mod(&mut app, &mut lua, KeyCode::Right, KeyModifiers::CONTROL);
        press(&mut app, &mut lua, KeyCode::Tab);
        assert!(app.editor.text().contains("  "));
        press(&mut app, &mut lua, KeyCode::Backspace);
        press(&mut app, &mut lua, KeyCode::Delete);
    }

    #[test]
    fn rotating_error_and_last_error_is_tracked() {
        let (mut app, mut lua, _) = setup();
        type_text(&mut app, &mut lua, "x = = 1");
        assert!(matches!(
            press(&mut app, &mut lua, KeyCode::Enter),
            Action::None
        ));
        assert!(app.last_error.is_some());
        assert!(output_text(&app).contains("unexpected symbol"));
    }

    fn select_row(app: &mut App, lua: &mut Lua, needle: &str) {
        press(app, lua, KeyCode::Home);
        for _ in 0..200 {
            let selected = app.inspector.selected();
            if app.inspector.rows()[selected].text.contains(needle) {
                return;
            }
            press(app, lua, KeyCode::Down);
        }
        panic!("row not found: {needle}");
    }

    #[test]
    fn inspector_renders_globals_expansion_cycles_cap_and_traceback() {
        let (mut app, mut lua, interrupts) = setup();
        lua.exec(
            "s = 'hello world'\n\
             t = { a = 1 }\n\
             cyc = {}\n\
             cyc.self = cyc\n\
             big = {}\n\
             for i = 1, 600 do big[i] = i end",
        )
        .unwrap();
        app.finish_evaluation(&mut lua, None);
        press(&mut app, &mut lua, KeyCode::F(3));
        assert_eq!(app.focus, Focus::Inspector);
        select_row(&mut app, &mut lua, "s  string");
        let rendered = render(&mut app, 100, 30);
        assert!(rendered.contains("s  string: \"hello world\""));

        select_row(&mut app, &mut lua, " t  table");
        assert!(render(&mut app, 100, 30).contains("t  table: table (1 entries)"));
        press(&mut app, &mut lua, KeyCode::Enter);
        press(&mut app, &mut lua, KeyCode::Down);
        assert!(render(&mut app, 100, 30).contains("a  number: 1"));
        press(&mut app, &mut lua, KeyCode::Left);
        press(&mut app, &mut lua, KeyCode::Left);
        assert!(
            app.inspector
                .rows()
                .iter()
                .all(|row| !row.text.contains("a  number: 1"))
        );

        select_row(&mut app, &mut lua, " cyc  table");
        press(&mut app, &mut lua, KeyCode::Right);
        press(&mut app, &mut lua, KeyCode::Down);
        let rendered = render(&mut app, 100, 30);
        assert!(rendered.contains("↻ self  table"));
        assert!(
            app.inspector
                .rows()
                .iter()
                .any(|row| row.text.contains("(already open)"))
        );
        select_row(&mut app, &mut lua, "self  table");
        let rows_before = app.inspector.rows().len();
        press(&mut app, &mut lua, KeyCode::Enter);
        assert_eq!(app.inspector.rows().len(), rows_before);

        select_row(&mut app, &mut lua, " big  table");
        press(&mut app, &mut lua, KeyCode::Enter);
        press(&mut app, &mut lua, KeyCode::Char('/'));
        type_text(&mut app, &mut lua, "more");
        press(&mut app, &mut lua, KeyCode::Enter);
        assert!(render(&mut app, 100, 30).contains("… 100 more"));
        press(&mut app, &mut lua, KeyCode::Char('/'));
        press(&mut app, &mut lua, KeyCode::Enter);
        press(&mut app, &mut lua, KeyCode::Esc);
        assert_eq!(app.focus, Focus::Editor);

        type_text(&mut app, &mut lua, "error('boom')");
        let action = press(&mut app, &mut lua, KeyCode::Enter);
        evaluate(&mut app, &mut lua, &interrupts, action);
        press(&mut app, &mut lua, KeyCode::F(3));
        select_row(&mut app, &mut lua, "s  string");
        let inspector = render_inspector(&mut app);
        assert!(inspector.contains("Last error traceback"));
        assert!(inspector.contains("stdin:1: in main chunk"));
        let globals_at = inspector.find("s  string: \"hello world\"").unwrap();
        let traceback_at = inspector.find("stdin:1: in main chunk").unwrap();
        assert!(globals_at < traceback_at);

        press(&mut app, &mut lua, KeyCode::Esc);
        type_text(&mut app, &mut lua, "x = 1");
        let action = press(&mut app, &mut lua, KeyCode::Enter);
        evaluate(&mut app, &mut lua, &interrupts, action);
        assert!(!render(&mut app, 100, 30).contains("Last error traceback"));
    }

    fn stdin_setup() -> (
        Rc<RefCell<App>>,
        Lua,
        Interrupts,
        std::sync::mpsc::Sender<Event>,
    ) {
        let mut lua = Lua::new();
        let output = Rc::new(RefCell::new(OutputBuffer::new()));
        let stdout = Rc::clone(&output);
        lua.set_stdout(move |bytes| stdout.borrow_mut().push_bytes(OutputStyle::Normal, bytes));
        let stderr = Rc::clone(&output);
        lua.set_stderr(move |bytes| stderr.borrow_mut().push_bytes(OutputStyle::Error, bytes));
        let (input, sender, _) = Input::headless();
        let app = App::new(output, HistoryFile::memory(), Some(input), &mut lua);
        let app = Rc::new(RefCell::new(app));
        let interrupts = Interrupts::install(&lua);
        let weak = Rc::downgrade(&app);
        let handle = lua.interrupt_handle();
        lua.set_stdin(move || {
            let app_rc = weak.upgrade()?;
            app_rc.borrow_mut().begin_stdin_prompt();
            let outcome = loop {
                if handle.is_pending() {
                    break StdinOutcome::Eof;
                }
                let received = app_rc.borrow().next_event(Duration::from_millis(10));
                match received {
                    Received::Timeout => {}
                    Received::Closed => break StdinOutcome::Eof,
                    Received::Event(event) => {
                        let outcome = app_rc.borrow_mut().handle_stdin_event(event);
                        if !matches!(outcome, StdinOutcome::Continue) {
                            break outcome;
                        }
                    }
                }
            };
            app_rc.borrow_mut().end_stdin_prompt();
            match outcome {
                StdinOutcome::Line(line) => Some(line),
                StdinOutcome::Eof | StdinOutcome::Continue => None,
            }
        });
        (app, lua, interrupts, sender)
    }

    fn send_text(sender: &std::sync::mpsc::Sender<Event>, text: &str) {
        for character in text.chars() {
            let event = if character == '\n' {
                key(KeyCode::Enter, KeyModifiers::empty())
            } else {
                key(KeyCode::Char(character), KeyModifiers::empty())
            };
            sender.send(event).unwrap();
        }
    }

    fn run_action(app: &Rc<RefCell<App>>, lua: &mut Lua, interrupts: &Interrupts, action: Action) {
        if let Action::Evaluate(function) = action {
            app.borrow_mut().start_evaluation();
            let output = Rc::clone(&app.borrow().output);
            let mut messages = OutputMessages::new(output);
            let error = session::run(lua, interrupts, &function, &mut messages);
            app.borrow_mut().finish_evaluation(lua, error);
        }
    }

    fn submit_chunk(
        app: &Rc<RefCell<App>>,
        lua: &mut Lua,
        interrupts: &Interrupts,
        sender: &std::sync::mpsc::Sender<Event>,
        chunk: &str,
        stdin: &str,
    ) {
        let action = {
            let mut app_ref = app.borrow_mut();
            type_text(&mut app_ref, lua, chunk);
            press(&mut app_ref, lua, KeyCode::Enter)
        };
        send_text(sender, stdin);
        run_action(app, lua, interrupts, action);
    }

    #[test]
    fn stdin_prompt_feeds_io_read_and_io_lines() {
        let (app, mut lua, interrupts, sender) = stdin_setup();
        submit_chunk(
            &app,
            &mut lua,
            &interrupts,
            &sender,
            "local n, s = io.read('n', 'l'); print(n, s)",
            "42 rest\n",
        );
        let output = output_text(&app.borrow());
        assert!(output.contains("42 rest"), "{output:?}");
        assert!(output.contains("42     rest"), "{output:?}");

        let action = {
            let mut app_ref = app.borrow_mut();
            type_text(
                &mut app_ref,
                &mut lua,
                "for line in io.lines() do print(line) end",
            );
            press(&mut app_ref, &mut lua, KeyCode::Enter)
        };
        send_text(&sender, "one\ntwo\n");
        sender
            .send(key(KeyCode::Char('d'), KeyModifiers::CONTROL))
            .unwrap();
        run_action(&app, &mut lua, &interrupts, action);
        let output = output_text(&app.borrow());
        assert!(output.contains("one"));
        assert!(output.contains("two"));
    }

    #[test]
    fn debug_debug_reads_stdin_prompt_commands() {
        let (app, mut lua, interrupts, sender) = stdin_setup();
        let action = {
            let mut app_ref = app.borrow_mut();
            type_text(&mut app_ref, &mut lua, "debug.debug(); print('after')");
            press(&mut app_ref, &mut lua, KeyCode::Enter)
        };
        send_text(&sender, "x = 7\nprint(x)\ncont\n");
        run_action(&app, &mut lua, &interrupts, action);
        let output = output_text(&app.borrow());
        assert!(output.contains("lua_debug>"));
        assert!(output.contains("7"));
        assert!(output.contains("after"));
    }

    #[test]
    fn ctrl_c_during_stdin_prompt_interrupts_the_chunk() {
        let (app, mut lua, interrupts, sender) = stdin_setup();
        let action = {
            let mut app_ref = app.borrow_mut();
            type_text(
                &mut app_ref,
                &mut lua,
                "local x = io.read('l'); print('got', x)",
            );
            press(&mut app_ref, &mut lua, KeyCode::Enter)
        };
        let handle = lua.interrupt_handle();
        let event_sender = sender.clone();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            handle.interrupt();
            event_sender
                .send(key(KeyCode::Char('c'), KeyModifiers::CONTROL))
                .unwrap();
        });
        run_action(&app, &mut lua, &interrupts, action);
        thread.join().unwrap();
        let output = output_text(&app.borrow());
        assert!(output.contains("interrupted!"), "{output}");
    }

    #[test]
    fn stdin_prompt_renders_its_prompt_and_help_hint() {
        let (mut app, mut lua, interrupts) = setup();
        let _ = &interrupts;
        app.begin_stdin_prompt();
        app.handle_stdin_event(key(KeyCode::Char('p'), KeyModifiers::empty()));
        app.handle_stdin_event(key(KeyCode::Char('1'), KeyModifiers::empty()));
        let rendered = render(&mut app, 100, 30);
        assert!(rendered.contains("stdin> p1"));
        assert!(rendered.contains("Enter send line"));
        assert!(rendered.contains("Ctrl-D EOF"));
        app.end_stdin_prompt();
        let _ = &mut lua;
    }

    #[test]
    fn inspector_filter_and_navigation_keys_work() {
        let (mut app, mut lua, _) = setup();
        lua.exec("alpha = 1; beta = 2; gamma = 3").unwrap();
        app.finish_evaluation(&mut lua, None);
        press(&mut app, &mut lua, KeyCode::F(3));
        press(&mut app, &mut lua, KeyCode::Char('/'));
        type_text(&mut app, &mut lua, "beta");
        assert!(app.inspector.is_filtering());
        let rows = app.inspector.rows();
        assert!(rows.iter().any(|row| row.text.contains("beta")));
        assert!(rows.iter().all(|row| row.text.contains("beta")));
        press(&mut app, &mut lua, KeyCode::Backspace);
        press(&mut app, &mut lua, KeyCode::Char('t'));
        press(&mut app, &mut lua, KeyCode::Enter);
        assert!(!app.inspector.is_filtering());
        assert!(
            app.inspector
                .rows()
                .iter()
                .all(|row| row.text.contains("bet"))
        );
        press(&mut app, &mut lua, KeyCode::Down);
        press(&mut app, &mut lua, KeyCode::PageDown);
        press(&mut app, &mut lua, KeyCode::PageUp);
        press(&mut app, &mut lua, KeyCode::Up);
        press(&mut app, &mut lua, KeyCode::Esc);
        assert_eq!(app.focus, Focus::Editor);
    }
}
