//! The REPL core that the front ends share: the plain REPL ([`crate::repl`]) and the
//! full-screen interface of `--tui` ([`crate::tui`]).
//!
//! It ports the parts of `doREPL` in `lua.c` that neither read nor write a terminal:
//!
//! - [`submit`] compiles what was typed (`loadline`, `addreturn`, `multiline`, `incomplete`
//!   and `checklocal`) and says whether the chunk is [ready](Step::Ready),
//!   [incomplete](Step::Incomplete) or [wrong](Step::Error).
//! - [`prompt`] looks up `_PROMPT` and `_PROMPT2` (`get_prompt`).
//! - [`run`] calls a compiled chunk and prints its results (`docall` and `l_print`).
//! - [`HistoryFile`] is the history file, so both front ends read and extend the same one.
//!
//! What `lua.c` writes to standard error (errors, `checklocal`'s warning, `l_print`'s
//! "error calling 'print'") goes to a [`Messages`] instead: [`Stderr`] for the plain REPL, the
//! output pane for the full-screen one.

use std::path::PathBuf;

use rust_lua::{Error, ErrorKind, Function, Lua, Value};
use rustyline::history::{FileHistory, History};

use crate::run::{self, Interrupts};

/// `> `: the default prompt (`LUA_PROMPT`).
pub const PROMPT: &str = "> ";
/// `>> `: the default continuation prompt (`LUA_PROMPT2`).
pub const PROMPT2: &str = ">> ";

/// The warning of `checklocal`.
const LOCAL_WARNING: &str = "warning: locals do not survive across lines in interactive mode";

/// Where the REPL core sends what `lua.c` writes to standard error. Each call is one message
/// without its final line break.
pub trait Messages {
    /// An error: a chunk that does not compile or that fails (with its traceback), or
    /// `error calling 'print' (...)`. `lua.c` prints it with `l_message`, without the program
    /// name.
    fn error(&mut self, message: &str);

    /// The REPL's own warning about `local` declarations (`checklocal`). Lua's `warn` does
    /// not come here.
    fn warning(&mut self, message: &str);
}

/// [`Messages`] on standard error, one line each, as `lua.c` writes them.
pub struct Stderr;

impl Messages for Stderr {
    fn error(&mut self, message: &str) {
        eprintln!("{message}");
    }

    fn warning(&mut self, message: &str) {
        eprintln!("{message}");
    }
}

/// What [`submit`] made of the text of a chunk.
pub enum Step {
    /// The chunk compiled: [`run`] it.
    Ready(Function),
    /// The chunk is not finished: its syntax error says that it ends at `<eof>`
    /// (`incomplete`). A front end reads another line and submits the longer text. If no
    /// more input comes, this error is the one to report.
    Incomplete(Error),
    /// The chunk does not compile: report the error.
    Error(Error),
}

/// Compiles the text of a chunk typed at the REPL, the way `loadline` treats what it reads.
///
/// `first` says whether `text` is submitted for the first time: the plain REPL's first line,
/// or a full-screen editor's text before an [`Incomplete`](Step::Incomplete). Then
/// `return <text>;` is tried first, so an expression prints its value (`addreturn`). If that
/// does not compile, a `local` declaration gets [`Messages::warning`] (`checklocal`), and the
/// text is compiled as a statement. After an `Incomplete`, the text (now with continuation
/// lines, joined by `\n`) is compiled only as a statement (`multiline`). Chunks are named
/// `=stdin`, like `lua.c`'s.
pub fn submit(lua: &mut Lua, text: &str, first: bool, messages: &mut dyn Messages) -> Step {
    if first {
        if let Ok(function) = load(lua, format!("return {text};")) {
            return Step::Ready(function);
        }
        check_local(text, messages);
    }
    match load(lua, text) {
        Ok(function) => Step::Ready(function),
        Err(error) if incomplete(&error) => Step::Incomplete(error),
        Err(error) => Step::Error(error),
    }
}

/// Compiles `source` as typed at the REPL (`luaL_loadbuffer` with the name `=stdin`).
fn load(lua: &mut Lua, source: impl AsRef<[u8]>) -> Result<Function, Error> {
    lua.load(source).set_name("=stdin").into_function()
}

/// Whether `error` is a syntax error for an incomplete statement, which says the chunk ends
/// with `<eof>` (`incomplete`).
fn incomplete(error: &Error) -> bool {
    error.kind() == ErrorKind::Syntax && error.message().ends_with("<eof>")
}

/// Warns that `local` declarations do not survive lines (`checklocal`): `line` starts with
/// `local` and a blank, after any blanks.
fn check_local(line: &str, messages: &mut dyn Messages) {
    let trimmed = line.trim_start_matches([' ', '\t']);
    if let Some(rest) = trimmed.strip_prefix("local")
        && rest.starts_with([' ', '\t'])
    {
        messages.warning(LOCAL_WARNING);
    }
}

/// Runs a chunk that [`submit`] compiled, as `doREPL` does: the call is `docall` (a
/// traceback on error, and Ctrl-C interrupts it through `interrupts`), and any results go
/// to the global `print` (`l_print`). Errors go to `messages`; the error message (with its
/// traceback, when there is one) is also returned, so the full-screen interface can keep the
/// traceback of the last error and clear it on the next success.
pub fn run(
    lua: &mut Lua,
    interrupts: &Interrupts,
    function: &Function,
    messages: &mut dyn Messages,
) -> Option<String> {
    match run::call_main::<Vec<Value>>(lua, interrupts, function, ()) {
        Ok(values) => print_values(lua, values, messages),
        Err(error) => {
            let message = error.to_string();
            messages.error(&message);
            Some(message)
        }
    }
}

/// `l_print`: prints the results of a chunk by calling the global `print`.
fn print_values(lua: &mut Lua, values: Vec<Value>, messages: &mut dyn Messages) -> Option<String> {
    if values.is_empty() {
        return None;
    }
    let print = match lua.get_global::<Value>("print") {
        Ok(Value::Function(function)) => function,
        Ok(value) => {
            let message = format!(
                "error calling 'print' (attempt to call a {} value)",
                value.type_name()
            );
            messages.error(&message);
            return Some(message);
        }
        Err(error) => {
            let message = format!("error calling 'print' ({})", error.message());
            messages.error(&message);
            return Some(message);
        }
    };
    if let Err(error) = print.call::<()>(lua, values) {
        let message = format!("error calling 'print' ({})", error.message());
        messages.error(&message);
        return Some(message);
    }
    None
}

/// The prompt for the first or a continuation line: `_PROMPT` or `_PROMPT2`, with
/// `tostring` applied, else [`PROMPT`] or [`PROMPT2`] (`get_prompt`).
pub fn prompt(lua: &mut Lua, first: bool) -> String {
    let name = if first { "_PROMPT" } else { "_PROMPT2" };
    let default = if first { PROMPT } else { PROMPT2 };
    match lua.get_global::<Value>(name) {
        Ok(Value::Nil) | Err(_) => default.to_string(),
        Ok(value) => lua
            .to_string(&value)
            .unwrap_or_else(|_| default.to_string()),
    }
}

/// The REPL's persistent history, one file for both front ends. It is rustyline's
/// [`FileHistory`] format, kept under the platform's data directory:
/// `$XDG_DATA_HOME/rust-lua/history` (or `~/.local/share`) on Unix,
/// `~/Library/Application Support/rust-lua/history` on macOS and
/// `%APPDATA%\rust-lua\history` on Windows. Without a data directory there is no file, and
/// the history lasts only as long as the session.
pub struct HistoryFile {
    path: Option<PathBuf>,
}

impl HistoryFile {
    /// The history file of this user.
    pub fn locate() -> HistoryFile {
        HistoryFile {
            path: data_dir().map(|dir| dir.join("rust-lua").join("history")),
        }
    }

    /// A history without a file, for tests and headless front ends.
    #[cfg(test)]
    pub(crate) fn memory() -> HistoryFile {
        HistoryFile { path: None }
    }

    /// Reads the history, creating the file's directory first. A missing or unreadable file
    /// gives an empty history.
    pub fn load(&self) -> FileHistory {
        let mut history = FileHistory::new();
        if let Some(path) = &self.path {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = history.load(path);
        }
        history
    }

    /// Writes the entries added since [`load`](HistoryFile::load) to the file, like
    /// rustyline's `save_history`. Failures are ignored: the history is a convenience.
    pub fn save(&self, history: &mut FileHistory) {
        if let Some(path) = &self.path {
            let _ = history.save(path);
        }
    }
}

/// Keeps the text of a chunk in `history`, unless it is empty (`lua_saveline` in
/// `loadline`). The text is what was typed, not `return <text>;`.
pub fn save_line(history: &mut FileHistory, text: &str) {
    if !text.is_empty() {
        let _ = history.add(text);
    }
}

/// The platform's data directory (`XDG_DATA_HOME`, `~/Library/Application Support`, or
/// `%APPDATA%`).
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The messages a test received, `error: ...` or `warning: ...` each.
    #[derive(Default)]
    struct Recorder(Vec<String>);

    impl Messages for Recorder {
        fn error(&mut self, message: &str) {
            self.0.push(format!("error: {message}"));
        }

        fn warning(&mut self, message: &str) {
            self.0.push(format!("warning: {message}"));
        }
    }

    /// A state whose `print` appends its arguments, joined by tabs, to the global `printed`.
    fn state() -> Lua {
        let mut lua = Lua::new();
        lua.exec(
            "printed = {}
            print = function(...)
                local parts = {}
                for i = 1, select('#', ...) do parts[i] = tostring((select(i, ...))) end
                printed[#printed + 1] = table.concat(parts, '\\t')
            end",
        )
        .unwrap();
        lua
    }

    /// What `print` received in [`state`].
    fn printed(lua: &mut Lua) -> Vec<String> {
        let table: rust_lua::Table = lua.get_global("printed").unwrap();
        let length = table.length(lua).unwrap();
        (1..=length)
            .map(|index| table.get::<String>(lua, index).unwrap())
            .collect()
    }

    /// Submits `text` and runs it if it is ready; returns how `submit` classified it.
    fn eval(lua: &mut Lua, text: &str, first: bool, messages: &mut Recorder) -> &'static str {
        let interrupts = Interrupts::install(lua);
        match submit(lua, text, first, messages) {
            Step::Ready(function) => {
                let _ = run(lua, &interrupts, &function, messages);
                "ready"
            }
            Step::Incomplete(error) => {
                assert!(error.message().ends_with("<eof>"), "{error}");
                "incomplete"
            }
            Step::Error(error) => {
                messages.error(&error.to_string());
                "error"
            }
        }
    }

    #[test]
    fn expressions_print_their_values_and_statements_do_not() {
        let mut lua = state();
        let mut messages = Recorder::default();
        assert_eq!(eval(&mut lua, "1 + 1, 'x'", true, &mut messages), "ready");
        assert_eq!(eval(&mut lua, "x = 3", true, &mut messages), "ready");
        assert_eq!(eval(&mut lua, "x", true, &mut messages), "ready");
        // No results, no call to `print`.
        assert_eq!(eval(&mut lua, "return", true, &mut messages), "ready");
        assert_eq!(printed(&mut lua), ["2\tx", "3"]);
        assert!(messages.0.is_empty(), "{:?}", messages.0);
    }

    #[test]
    fn unfinished_chunks_are_incomplete_until_they_compile() {
        let mut lua = state();
        let mut messages = Recorder::default();
        let mut text = String::from("for i = 1, 2 do");
        assert_eq!(eval(&mut lua, &text, true, &mut messages), "incomplete");
        text.push_str("\nprint(i)");
        assert_eq!(eval(&mut lua, &text, false, &mut messages), "incomplete");
        text.push_str("\nend");
        assert_eq!(eval(&mut lua, &text, false, &mut messages), "ready");
        assert_eq!(printed(&mut lua), ["1", "2"]);
        assert!(messages.0.is_empty(), "{:?}", messages.0);
    }

    #[test]
    fn return_is_tried_only_on_the_first_submission() {
        let mut lua = state();
        let mut messages = Recorder::default();
        // A call statement after continuation lines prints nothing, as in `lua.c`, where
        // `return` is only added to a chunk's first line.
        assert_eq!(eval(&mut lua, "select(1, 7)", true, &mut messages), "ready");
        assert_eq!(
            eval(&mut lua, "select(1, 8)", false, &mut messages),
            "ready"
        );
        assert_eq!(printed(&mut lua), ["7"]);
    }

    #[test]
    fn syntax_and_runtime_errors_go_to_the_messages() {
        let mut lua = state();
        let mut messages = Recorder::default();
        assert_eq!(eval(&mut lua, "x = = 1", true, &mut messages), "error");
        assert_eq!(
            eval(&mut lua, "error('boom')", true, &mut messages),
            "ready"
        );
        assert_eq!(
            messages.0,
            [
                "error: stdin:1: unexpected symbol near '='",
                "error: stdin:1: boom\nstack traceback:\n\t[C]: in global 'error'\n\
                 \tstdin:1: in main chunk\n\t[C]: in ?",
            ]
        );
    }

    #[test]
    fn local_declarations_get_the_checklocal_warning() {
        let mut lua = state();
        let mut messages = Recorder::default();
        for text in ["local x = 1", " \tlocal\tx", "local function f() end"] {
            assert_eq!(eval(&mut lua, text, true, &mut messages), "ready");
        }
        // Not a declaration, or not the first submission: no warning.
        assert_eq!(eval(&mut lua, "localx = 1", true, &mut messages), "ready");
        assert_eq!(eval(&mut lua, "local y = 2", false, &mut messages), "ready");
        // An incomplete declaration warns once, on its first submission.
        assert_eq!(
            eval(&mut lua, "local t = {", true, &mut messages),
            "incomplete"
        );
        assert_eq!(
            eval(&mut lua, "local t = {\n}", false, &mut messages),
            "ready"
        );
        assert_eq!(messages.0, vec![format!("warning: {LOCAL_WARNING}"); 4]);
    }

    #[test]
    fn print_failures_are_reported_like_l_print() {
        let mut lua = state();
        let mut messages = Recorder::default();
        lua.exec("print = 42").unwrap();
        assert_eq!(eval(&mut lua, "1", true, &mut messages), "ready");
        lua.exec("print = function() error('no output', 0) end")
            .unwrap();
        assert_eq!(eval(&mut lua, "1", true, &mut messages), "ready");
        // Nothing to print: `print` is not even looked up.
        lua.exec("print = nil").unwrap();
        assert_eq!(eval(&mut lua, "x = 1", true, &mut messages), "ready");
        assert_eq!(
            messages.0,
            [
                "error: error calling 'print' (attempt to call a number value)",
                "error: error calling 'print' (no output)",
            ]
        );
    }

    #[test]
    fn prompts_come_from_the_globals_through_tostring() {
        let mut lua = state();
        assert_eq!(prompt(&mut lua, true), PROMPT);
        assert_eq!(prompt(&mut lua, false), PROMPT2);
        lua.exec("_PROMPT = 'lua> ' _PROMPT2 = 12").unwrap();
        assert_eq!(prompt(&mut lua, true), "lua> ");
        assert_eq!(prompt(&mut lua, false), "12");
        lua.exec("_PROMPT = setmetatable({}, {__tostring = function() return 'meta> ' end})")
            .unwrap();
        assert_eq!(prompt(&mut lua, true), "meta> ");
        // A `__tostring` that fails gives the default prompt.
        lua.exec("_PROMPT = setmetatable({}, {__tostring = function() error('no') end})")
            .unwrap();
        assert_eq!(prompt(&mut lua, true), PROMPT);
    }

    #[test]
    fn the_history_file_round_trips_and_skips_empty_chunks() {
        let dir = std::env::temp_dir().join(format!(
            "rust-lua-cli-history-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let file = HistoryFile {
            path: Some(dir.join("nested").join("history")),
        };
        let mut history = file.load();
        assert_eq!(history.len(), 0);
        save_line(&mut history, "print(1)");
        save_line(&mut history, "");
        save_line(&mut history, "for i = 1, 2 do\nprint(i)\nend");
        file.save(&mut history);

        let reloaded = file.load();
        let entries: Vec<&String> = reloaded.iter().collect();
        assert_eq!(entries, ["print(1)", "for i = 1, 2 do\nprint(i)\nend"]);
        let _ = std::fs::remove_dir_all(&dir);

        // Without a data directory there is nothing to read or write.
        let nowhere = HistoryFile { path: None };
        let mut history = nowhere.load();
        save_line(&mut history, "x");
        nowhere.save(&mut history);
        assert_eq!(history.len(), 1);
    }
}
