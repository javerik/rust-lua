//! The read-eval-print loop (`doREPL` and its helpers in `lua.c`).
//!
//! Each line is first compiled as `return <line>;` and, if that fails, as a
//! statement, reading continuation lines while the syntax error says the
//! chunk ends with `<eof>` (`addreturn`, `multiline`). On a terminal the
//! lines are read with line editing and kept in a history file under the
//! platform's data directory; without one the prompt is printed and the
//! line read plainly, as `lua.c` does without a readline library.
//!
//! Ctrl-C is handled by [`crate::run::Interrupts`]: it interrupts the
//! chunk that is running, and at the prompt it abandons the line.

use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;

use rust_lua::{Error, ErrorKind, Function, Lua, Value};

use crate::run::{self, Interrupts};

/// `> `: the default prompt (`LUA_PROMPT`).
const PROMPT: &str = "> ";
/// `>> `: the default continuation prompt (`LUA_PROMPT2`).
const PROMPT2: &str = ">> ";

/// Runs the REPL until end of input (`doREPL`); errors are printed without
/// the program name and do not end it.
///
/// `readline` is the value of `LUA_READLINELIB` (`None` if it is unset or
/// `-E` ignores the environment). rust-lua has its own line editing and
/// loads no readline library, so any value behaves like a library that
/// fails to load in `lua.c`: a warning and lines read without editing.
pub fn run(lua: &mut Lua, interrupts: &Interrupts, readline: Option<&str>) {
    let mut reader = init_readline(lua, readline);
    loop {
        match load_line(lua, &mut reader) {
            Read::Eof => break,
            Read::Interrupted => continue,
            Read::Ready(Ok(function)) => {
                match run::call_main::<Vec<Value>>(lua, interrupts, &function, ()) {
                    Ok(values) => print_values(lua, values),
                    Err(error) => run::report(None, &error),
                }
            }
            Read::Ready(Err(error)) => run::report(None, &error),
        }
    }
    reader.finish();
    // `lua_writeline` at the end of `doREPL`: finish the last prompt line.
    println!();
}

/// Chooses how lines are read (`lua_initreadline`). For a library named in
/// `LUA_READLINELIB` it emits the reference's warning, in the same three
/// pieces, so it shows only with `-W` or `warn("@on")`.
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

/// What a line read from the REPL produced.
enum Read {
    /// A compiled chunk, or the error to report for it.
    Ready(Result<Function, Error>),
    /// Ctrl-C at the prompt: the line is abandoned.
    Interrupted,
    /// End of input: the REPL ends.
    Eof,
}

/// `loadline`: reads one chunk (with continuation lines) and saves it in
/// the history.
fn load_line(lua: &mut Lua, reader: &mut Reader) -> Read {
    let mut text = match reader.readline(lua, true) {
        Input::Line(line) => line,
        Input::Interrupted => return Read::Interrupted,
        Input::Eof => return Read::Eof,
    };
    // `addreturn`: `return <line>;` first, silently falling back to the
    // line as a statement (with continuation lines).
    let compiled = match lua
        .load(format!("return {text};").as_bytes())
        .set_name("=stdin")
        .into_function()
    {
        Ok(function) => Ok(function),
        Err(_) => multiline(lua, reader, &mut text),
    };
    // The history keeps the line(s) as typed, not `return <line>;`.
    reader.save(&text);
    Read::Ready(compiled)
}

/// `multiline`: reads continuation lines while compiling `text` fails
/// because the chunk is incomplete (its message ends with `<eof>`).
fn multiline(lua: &mut Lua, reader: &mut Reader, text: &mut String) -> Result<Function, Error> {
    check_local(text);
    loop {
        match lua.load(text.as_bytes()).set_name("=stdin").into_function() {
            Ok(function) => return Ok(function),
            Err(error) if incomplete(&error) => match reader.readline(lua, false) {
                Input::Line(line) => {
                    text.push('\n');
                    text.push_str(&line);
                }
                // No more input: the incomplete chunk is the error.
                Input::Eof | Input::Interrupted => return Err(error),
            },
            Err(error) => return Err(error),
        }
    }
}

/// Whether `error` is a syntax error for an incomplete statement, which
/// says the chunk ends with `<eof>` (`incomplete`).
fn incomplete(error: &Error) -> bool {
    error.kind() == ErrorKind::Syntax && error.message().ends_with("<eof>")
}

/// Warns that `local` declarations do not survive lines (`checklocal`).
fn check_local(line: &str) {
    let trimmed = line.trim_start_matches([' ', '\t']);
    if let Some(rest) = trimmed.strip_prefix("local") {
        if rest.starts_with(' ') || rest.starts_with('\t') {
            eprintln!("warning: locals do not survive across lines in interactive mode");
        }
    }
}

/// `l_print`: prints the results of a line by calling `print`.
fn print_values(lua: &mut Lua, values: Vec<Value>) {
    if values.is_empty() {
        return;
    }
    let print = match lua.get_global::<Value>("print") {
        Ok(Value::Function(function)) => function,
        Ok(value) => {
            eprintln!(
                "error calling 'print' (attempt to call a {} value)",
                value.type_name()
            );
            return;
        }
        Err(error) => {
            eprintln!("error calling 'print' ({})", error.message());
            return;
        }
    };
    if let Err(error) = print.call::<()>(lua, values) {
        eprintln!("error calling 'print' ({})", error.message());
    }
}

/// The prompt for the first or a continuation line: `_PROMPT`/`_PROMPT2`,
/// with `tostring` applied, else the default (`get_prompt`).
fn prompt(lua: &mut Lua, first: bool) -> String {
    let name = if first { "_PROMPT" } else { "_PROMPT2" };
    let default = if first { PROMPT } else { PROMPT2 };
    match lua.get_global::<Value>(name) {
        Ok(Value::Nil) | Err(_) => default.to_string(),
        Ok(value) => lua
            .to_string(&value)
            .unwrap_or_else(|_| default.to_string()),
    }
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

/// How the REPL reads lines: with line editing and a history file on a
/// terminal, plainly otherwise.
enum Reader {
    /// A terminal, with rustyline and the history file (if one could be
    /// opened).
    Terminal {
        editor: Box<rustyline::DefaultEditor>,
        history: Option<PathBuf>,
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
        let mut editor = match rustyline::DefaultEditor::new() {
            Ok(editor) => editor,
            Err(_) => return Reader::Plain,
        };
        let history = history_path();
        if let Some(path) = &history {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = editor.load_history(path);
        }
        Reader::Terminal {
            editor: Box::new(editor),
            history,
        }
    }

    /// Prompts and reads a line.
    fn readline(&mut self, lua: &mut Lua, first: bool) -> Input {
        let prompt = prompt(lua, first);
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

    /// Saves a non-empty line in the history (`lua_saveline`).
    fn save(&mut self, line: &str) {
        if line.is_empty() {
            return;
        }
        if let Reader::Terminal { editor, .. } = self {
            let _ = editor.add_history_entry(line);
        }
    }

    /// Writes the history file back and leaves the terminal in a sane
    /// state.
    fn finish(self) {
        if let Reader::Terminal {
            mut editor,
            history: Some(path),
        } = self
        {
            let _ = editor.save_history(&path);
        }
    }
}

/// The persistent history file, under the platform's data directory:
/// `$XDG_DATA_HOME/rust-lua/history` (or `~/.local/share`) on Unix,
/// `~/Library/Application Support/rust-lua/history` on macOS and
/// `%APPDATA%\rust-lua\history` on Windows.
fn history_path() -> Option<PathBuf> {
    data_dir().map(|dir| dir.join("rust-lua").join("history"))
}

/// The platform's data directory (`XDG_DATA_HOME`, `~/Library/Application
/// Support`, or `%APPDATA%`).
#[cfg(target_os = "macos")]
fn data_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"))
}

#[cfg(target_os = "windows")]
fn data_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(PathBuf::from)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn data_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
}
