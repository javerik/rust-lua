//! The plain read-eval-print loop (`doREPL` in `lua.c`), on standard input and output.
//!
//! The REPL logic itself, shared with the full-screen interface, is in [`crate::session`]:
//! each line is submitted first as `return <line>;` and then as a statement, and
//! continuation lines are read while the chunk is incomplete. This module reads the lines:
//! on a terminal with line editing and the history file ([`HistoryFile`]); without one it
//! prints the prompt and reads the line plainly, as `lua.c` does without a readline library.
//! Messages go to standard error ([`Stderr`]).
//!
//! Ctrl-C is handled by [`crate::run::Interrupts`]: it interrupts the chunk that is
//! running, and at the prompt it abandons the line.

use std::io::{BufRead, IsTerminal, Write};

use rust_lua::{Error, Function, Lua};
use rustyline::history::FileHistory;

use crate::run::Interrupts;
use crate::session::{self, HistoryFile, Messages, Stderr, Step};

/// Runs the REPL until end of input (`doREPL`); errors are printed without the program name
/// and do not end it.
///
/// `readline` is the value of `LUA_READLINELIB` (`None` if it is unset or `-E` ignores the
/// environment). rust-lua has its own line editing and loads no readline library, so any
/// value behaves like a library that fails to load in `lua.c`: a warning and lines read
/// without editing.
pub fn run(lua: &mut Lua, interrupts: &Interrupts, readline: Option<&str>) {
    let mut reader = init_readline(lua, readline);
    let mut messages = Stderr;
    loop {
        match load_line(lua, &mut reader, &mut messages) {
            Read::Eof => break,
            Read::Interrupted => continue,
            Read::Ready(function) => {
                let _ = session::run(lua, interrupts, &function, &mut messages);
            }
            Read::Failed(error) => messages.error(&error.to_string()),
        }
    }
    reader.finish();
    // `lua_writeline` at the end of `doREPL`: finish the last prompt line.
    println!();
}

/// Chooses how lines are read (`lua_initreadline`). For a library named in
/// `LUA_READLINELIB` it emits the reference's warning, in the same three pieces, so it shows
/// only with `-W` or `warn("@on")`.
fn init_readline(lua: &mut Lua, readline: Option<&str>) -> Reader {
    match readline {
        None => Reader::new(),
        Some(name) => {
            lua.warning("unable to load readline library '", true);
            lua.warning(name, true);
            lua.warning("'", false);
            Reader::Plain
        }
    }
}

/// What a chunk read from the REPL produced.
enum Read {
    /// A compiled chunk.
    Ready(Function),
    /// The error to report for the chunk.
    Failed(Error),
    /// Ctrl-C at the prompt: the line is abandoned.
    Interrupted,
    /// End of input: the REPL ends.
    Eof,
}

/// `loadline`: reads one chunk, with continuation lines while it is incomplete, and saves it
/// in the history.
fn load_line(lua: &mut Lua, reader: &mut Reader, messages: &mut dyn Messages) -> Read {
    let mut text = match reader.readline(lua, true) {
        Input::Line(line) => line,
        Input::Interrupted => return Read::Interrupted,
        Input::Eof => return Read::Eof,
    };
    let mut step = session::submit(lua, &text, true, messages);
    // `multiline`: more lines while the chunk is incomplete.
    let read = loop {
        match step {
            Step::Ready(function) => break Read::Ready(function),
            Step::Error(error) => break Read::Failed(error),
            Step::Incomplete(error) => match reader.readline(lua, false) {
                Input::Line(line) => {
                    text.push('\n');
                    text.push_str(&line);
                    step = session::submit(lua, &text, false, messages);
                }
                // No more input: the incomplete chunk is the error.
                Input::Eof | Input::Interrupted => break Read::Failed(error),
            },
        }
    };
    // The history keeps the line(s) as typed, not `return <line>;`.
    reader.save(&text);
    read
}

/// What [`Reader::readline`] got.
enum Input {
    /// A line, without its line break.
    Line(String),
    /// Ctrl-C at the prompt.
    Interrupted,
    /// End of input (Ctrl-D).
    Eof,
}

/// How the REPL reads lines: with line editing and a history file on a terminal, plainly
/// otherwise.
enum Reader {
    /// A terminal, with rustyline and the history file.
    Terminal {
        editor: Box<rustyline::Editor<(), FileHistory>>,
        history: HistoryFile,
    },
    /// A pipe or a file: print the prompt and read a line.
    Plain,
}

impl Reader {
    /// Chooses the reader for standard input.
    fn new() -> Reader {
        if !std::io::stdin().is_terminal() {
            return Reader::Plain;
        }
        let history = HistoryFile::locate();
        match rustyline::Editor::with_history(rustyline::Config::default(), history.load()) {
            Ok(editor) => Reader::Terminal {
                editor: Box::new(editor),
                history,
            },
            Err(_) => Reader::Plain,
        }
    }

    /// Prompts and reads a line.
    fn readline(&mut self, lua: &mut Lua, first: bool) -> Input {
        let prompt = session::prompt(lua, first);
        match self {
            Reader::Terminal { editor, .. } => match editor.readline(&prompt) {
                Ok(line) => Input::Line(line),
                Err(rustyline::error::ReadlineError::Interrupted) => Input::Interrupted,
                Err(_) => Input::Eof,
            },
            Reader::Plain => {
                print!("{prompt}");
                let _ = std::io::stdout().flush();
                let mut line = String::new();
                match std::io::stdin().lock().read_line(&mut line) {
                    Ok(0) | Err(_) => Input::Eof,
                    Ok(_) => {
                        if line.ends_with('\n') {
                            line.pop();
                            if line.ends_with('\r') {
                                line.pop();
                            }
                        }
                        Input::Line(line)
                    }
                }
            }
        }
    }

    /// Keeps a chunk in the history (`lua_saveline`).
    fn save(&mut self, text: &str) {
        if let Reader::Terminal { editor, .. } = self {
            session::save_line(editor.history_mut(), text);
        }
    }

    /// Writes the history file back.
    fn finish(self) {
        if let Reader::Terminal {
            mut editor,
            history,
        } = self
        {
            history.save(editor.history_mut());
        }
    }
}
