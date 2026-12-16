//! The standalone interpreter: the port of `lua.c`.
//!
//! [`main`] follows `main` and `pmain`: it parses the options ([`crate::args`]), opens the
//! libraries, builds the `arg` table, runs `LUA_INIT`, the `-e`/`-l` arguments and the
//! script ([`Startup`]), and enters the REPL ([`crate::repl`]). Chunks are run through
//! [`Function::call_main`], which reproduces `docall`: a protected call with the `msghandler`
//! traceback, from a `pmain`-like `[C]` frame, so `rust-lua` prints the tracebacks of
//! `lua5.5` byte for byte.
//!
//! `--tui` as the first argument, which `lua.c` does not have, opens the full-screen interface
//! instead ([`crate::tui`]). It is removed before the options are parsed, so the rest of the
//! command line means what it means to `lua.c`.

use std::io::{IsTerminal, Read};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rust_lua::{Error, FromLuaMulti, Function, IntoLuaMulti, Lua, StdLib, Value};

use crate::args::{self, HAS_EXEC, HAS_I, HAS_NOENV, HAS_V, Options};
use crate::{memlimit, repl};

/// The option that selects the full-screen interface, only as `argv[1]`.
const TUI_FLAG: &str = "--tui";

/// The version line printed by `-v` and by the interactive mode
/// (`print_version`): the crate version, the Lua release it follows and
/// the reference's copyright, `rust-lua 2.1.0 (Lua 5.5.1)  Copyright (C)
/// 1994-2026 Lua.org, PUC-Rio`.
pub fn version_line() -> String {
    let notice = rust_lua::LUA_COPYRIGHT
        .strip_prefix(rust_lua::LUA_RELEASE)
        .unwrap_or(rust_lua::LUA_COPYRIGHT);
    format!(
        "rust-lua {} ({}){notice}",
        rust_lua::VERSION,
        rust_lua::LUA_RELEASE
    )
}

/// The name of the readline library the REPL is asked to use
/// (`LUA_READLINELIB`), unless `-E` ignores the environment (`l_getenv`).
fn readline_library(options: Options) -> Option<String> {
    if options.flags & HAS_NOENV != 0 {
        return None;
    }
    std::env::var_os("LUA_READLINELIB").map(|name| name.to_string_lossy().into_owned())
}

/// The entry point of the binary (`main` in `lua.c`).
pub fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().collect();
    run(&argv)
}

/// Runs the interpreter with `argv`, the program name first (`pmain`).
pub fn run(argv: &[String]) -> ExitCode {
    if argv.get(1).is_some_and(|argument| argument == TUI_FLAG) {
        return run_tui(argv);
    }
    let progname = progname(argv);
    let options = match collect_args(progname, argv) {
        Ok(options) => options,
        Err(code) => return code,
    };
    let mut lua = match new_state(progname) {
        Ok(lua) => lua,
        Err(code) => return code,
    };
    if options.flags & HAS_V != 0 {
        println!("{}", version_line());
    }
    let interrupts = Interrupts::install(&lua);
    let startup = Startup { argv, options };
    if let Err(error) = startup.run(&mut lua, &interrupts) {
        report(progname, &error);
        return finish(lua, ExitCode::FAILURE);
    }
    let readline = readline_library(options);
    if options.flags & HAS_I != 0 {
        repl::run(&mut lua, &interrupts, readline.as_deref());
    } else if options.script == 0 && options.flags & (HAS_EXEC | HAS_V) == 0 {
        if std::io::stdin().is_terminal() {
            println!("{}", version_line());
            repl::run(&mut lua, &interrupts, readline.as_deref());
        } else if let Err(error) = handle_stdin(&mut lua, &interrupts) {
            report(progname, &error);
            return finish(lua, ExitCode::FAILURE);
        }
    }
    finish(lua, ExitCode::SUCCESS)
}

/// The program name for messages: `argv[0]`, or `lua` without one.
fn progname(argv: &[String]) -> &str {
    argv.first().map_or("lua", String::as_str)
}

/// Parses the options (`collectargs`); a bad one prints the usage and gives the exit code.
fn collect_args(progname: &str, argv: &[String]) -> Result<Options, ExitCode> {
    let options = args::collect(argv);
    if options.flags & args::HAS_ERROR != 0 {
        args::print_usage(progname, &argv[options.script]);
        return Err(ExitCode::FAILURE);
    }
    Ok(options)
}

/// The interpreter's state, still without libraries; a bad `RUST_LUA_MEMORY_LIMIT` is
/// reported and gives the exit code.
fn new_state(progname: &str) -> Result<Lua, ExitCode> {
    memlimit::empty_state().map_err(|message| {
        eprintln!("{progname}: {message}");
        ExitCode::FAILURE
    })
}

/// `rust-lua --tui [options] [script [args]]`: the options and the script as for `lua.c`,
/// run inside the full-screen interface, which then stays interactive. It needs a terminal
/// on standard input and output.
#[cfg(feature = "tui")]
fn run_tui(argv: &[String]) -> ExitCode {
    let progname = progname(argv);
    let argv: Vec<String> = argv[..1].iter().chain(&argv[2..]).cloned().collect();
    let options = match collect_args(progname, &argv) {
        Ok(options) => options,
        Err(code) => return code,
    };
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        eprintln!("{progname}: {TUI_FLAG} needs a terminal");
        return ExitCode::FAILURE;
    }
    let mut lua = match new_state(progname) {
        Ok(lua) => lua,
        Err(code) => return code,
    };
    let interrupts = Interrupts::install(&lua);
    let startup = Startup {
        argv: &argv,
        options,
    };
    let code = crate::tui::run(&mut lua, &interrupts, &startup);
    finish(lua, code)
}

/// `--tui` in a binary built without the `tui` feature: the usage error `lua.c` gives for
/// an unknown option, and why.
#[cfg(not(feature = "tui"))]
fn run_tui(argv: &[String]) -> ExitCode {
    let progname = progname(argv);
    args::print_usage(progname, TUI_FLAG);
    eprintln!("{progname}: built without TUI support (the 'tui' feature)");
    ExitCode::FAILURE
}

/// What `pmain` does between creating the state and the interactive mode: open the
/// libraries and run `LUA_INIT`, the `-e`/`-l`/`-W` arguments and the script. A front end
/// runs it once it can show what those chunks print.
pub struct Startup<'a> {
    argv: &'a [String],
    options: Options,
}

impl Startup<'_> {
    /// The program name, for messages such as [`message`]'s.
    #[cfg(feature = "tui")]
    pub fn progname(&self) -> &str {
        progname(self.argv)
    }

    /// Opens the standard libraries (with `-E`, ignoring the environment), creates `arg`,
    /// switches the collector to generational mode, and runs `LUA_INIT` (unless `-E`), then
    /// `-e`, `-l` and `-W` in order, then the script, as `pmain` does.
    ///
    /// It stops at the first error and returns it: the plain interpreter reports it and
    /// exits, the full-screen one shows it and stays interactive.
    pub fn run(&self, lua: &mut Lua, interrupts: &Interrupts) -> Result<(), Error> {
        let (argv, options) = (self.argv, self.options);
        if options.flags & HAS_NOENV != 0 {
            lua.set_no_environment();
        }
        lua.open_libs(StdLib::ALL);
        create_arg_table(lua, argv, options.script);
        // `LUA_GCRESTART` and `LUA_GCGEN`: the standalone interpreter collects
        // generational by default.
        let _ = lua.exec("collectgarbage('restart'); collectgarbage('generational')");
        if options.flags & HAS_NOENV == 0 {
            run_init(lua, interrupts)?;
        }
        run_args(lua, interrupts, argv, opt_limit(options, argv.len()))?;
        if options.script > 0 {
            handle_script(lua, interrupts, argv, options.script)?;
        }
        Ok(())
    }
}

/// Closes the state (`lua_close`) and returns `code`. With the
/// `opcode-stats` feature, it first writes the opcode histogram if
/// `RUST_LUA_OPCODE_STATS` asks for it.
fn finish(lua: Lua, code: ExitCode) -> ExitCode {
    #[cfg(feature = "opcode-stats")]
    crate::stats::dump(&lua);
    lua.close();
    code
}

/// Prints an error of the interpreter's startup on standard error (`report`).
fn report(progname: &str, error: &Error) {
    eprintln!("{}", message(progname, error));
}

/// The text `report` prints for an error outside the REPL: `l_message` puts the program name
/// in front. (The REPL prints errors without it.)
pub fn message(progname: &str, error: &Error) -> String {
    format!("{progname}: {error}")
}

/// `createargtable`: `arg[0]` is the script name (`argv[script]`), the
/// arguments after it get positive indices and the ones before it negative
/// indices.
fn create_arg_table(lua: &mut Lua, argv: &[String], script: usize) {
    let table = lua.create_table();
    for (index, argument) in argv.iter().enumerate() {
        let _ = table.set(lua, index as i64 - script as i64, argument.as_str());
    }
    let _ = lua.set_global("arg", table);
}

/// `optlim` in `pmain`: the first `argv` entry that is not an option.
fn opt_limit(options: Options, argc: usize) -> usize {
    if options.script > 0 {
        options.script
    } else {
        argc
    }
}

/// `handle_luainit`: `LUA_INIT_5_5`, then `LUA_INIT`; a value that starts
/// with `@` is a file, anything else a chunk.
fn run_init(lua: &mut Lua, interrupts: &Interrupts) -> Result<(), Error> {
    for name in ["LUA_INIT_5_5", "LUA_INIT"] {
        let Some(init) = std::env::var_os(name) else {
            continue;
        };
        let init = init.to_string_lossy().into_owned();
        let function = match init.strip_prefix('@') {
            Some(path) => lua.load_file(path)?.into_function()?,
            None => lua
                .load(init.as_bytes())
                .set_name(format!("={name}"))
                .into_function()?,
        };
        return call_main::<()>(lua, interrupts, &function, ());
    }
    Ok(())
}

/// `runargs`: turns warnings off, then runs `-e`, `-l` and `-W` in the
/// order they appear before the script.
fn run_args(
    lua: &mut Lua,
    interrupts: &Interrupts,
    argv: &[String],
    limit: usize,
) -> Result<(), Error> {
    lua.set_warnings(false);
    let mut index = 1;
    while index < limit {
        let argument = &argv[index];
        match argument.as_bytes().get(1) {
            Some(b'e') => {
                let statement = option_argument(argv, &mut index);
                let function = lua
                    .load(statement.as_bytes())
                    .set_name("=(command line)")
                    .into_function()?;
                call_main::<()>(lua, interrupts, &function, ())?;
            }
            Some(b'l') => {
                let library = option_argument(argv, &mut index);
                run_library(lua, interrupts, &library)?;
            }
            Some(b'W') => lua.set_warnings(true),
            _ => {}
        }
        index += 1;
    }
    Ok(())
}

/// The argument of the option at `index`: the rest of the same `argv`
/// entry, or the next entry (advancing `index`).
fn option_argument(argv: &[String], index: &mut usize) -> String {
    let argument = &argv[*index];
    if argument.len() > 2 {
        argument[2..].to_string()
    } else {
        *index += 1;
        argv[*index].clone()
    }
}

/// `dolibrary`: `globname = require(modname)`, where `-l g=mod` names the
/// global and a `-` in a bare module name starts its "version" suffix.
fn run_library(lua: &mut Lua, interrupts: &Interrupts, library: &str) -> Result<(), Error> {
    let (global, module) = match library.split_once('=') {
        Some((global, module)) => (global, module),
        None => (library.split('-').next().unwrap_or(library), library),
    };
    let require = match lua.get_global::<Value>("require")?.as_function() {
        Some(require) => require,
        None => return Err(Error::runtime("attempt to call a nil value")),
    };
    let value: Value = call_main(lua, interrupts, &require, (module,))?;
    lua.set_global(global, value)
}

/// `handle_script`: loads the script (standard input for `-`, unless the
/// previous argument is `--`) and runs it with the script arguments.
fn handle_script(
    lua: &mut Lua,
    interrupts: &Interrupts,
    argv: &[String],
    script: usize,
) -> Result<(), Error> {
    let name = &argv[script];
    let from_stdin = name == "-" && argv[script - 1] != "--";
    let function = if from_stdin {
        let source = read_stdin()?;
        lua.load(source).set_name("=stdin").into_function()?
    } else {
        lua.load_file(name)?.into_function()?
    };
    let script_args = script_args(lua)?;
    call_main::<()>(lua, interrupts, &function, script_args)
}

/// `pushargs`: the values `arg[1]` to `arg[#arg]`, the arguments a script
/// receives.
fn script_args(lua: &mut Lua) -> Result<Vec<Value>, Error> {
    let Some(table) = lua.get_global::<Value>("arg")?.as_table() else {
        return Err(Error::runtime("'arg' is not a table"));
    };
    let length = table.length(lua)?;
    let mut values = Vec::new();
    for index in 1..=length {
        values.push(table.get::<Value>(lua, index)?);
    }
    Ok(values)
}

/// `dofile(L, NULL)`: runs standard input as a file.
fn handle_stdin(lua: &mut Lua, interrupts: &Interrupts) -> Result<(), Error> {
    let source = read_stdin()?;
    let function = lua.load(source).set_name("=stdin").into_function()?;
    call_main::<()>(lua, interrupts, &function, ())
}

/// Reads all of standard input, skipping a UTF-8 BOM like
/// `luaL_loadfilex`.
fn read_stdin() -> Result<Vec<u8>, Error> {
    let mut source = Vec::new();
    std::io::stdin()
        .read_to_end(&mut source)
        .map_err(|error| file_error("read", "stdin", &error))?;
    if let Some(rest) = source.strip_prefix(&[0xEF, 0xBB, 0xBF][..]) {
        source = rest.to_vec();
    }
    Ok(source)
}

/// The message of `errfile`: `cannot <what> <name>: <reason>`.
fn file_error(what: &str, name: &str, error: &std::io::Error) -> Error {
    let text = error.to_string();
    let reason = text.split(" (os error").next().unwrap_or(&text);
    Error::runtime(format!("cannot {what} {name}: {reason}"))
}

/// Runs `function` like `docall`, with the interrupt handler armed for
/// the duration (the SIGINT handler of `lua.c`).
pub fn call_main<R: FromLuaMulti>(
    lua: &mut Lua,
    interrupts: &Interrupts,
    function: &Function,
    args: impl IntoLuaMulti,
) -> Result<R, Error> {
    interrupts.arm();
    let result = function.call_main(lua, args);
    interrupts.disarm();
    result
}

/// The Ctrl-C handler of the interpreter. `lua.c` installs a signal
/// handler around every `docall` that makes the running code fail with
/// `interrupted!`; here one handler is installed for the process and only
/// interrupts while a chunk runs ([`Interrupts::arm`]).
pub struct Interrupts {
    handle: rust_lua::InterruptHandle,
    armed: Arc<AtomicBool>,
}

impl Interrupts {
    /// Installs the handler for `lua`'s state.
    pub fn install(lua: &Lua) -> Interrupts {
        let handle = lua.interrupt_handle();
        let armed = Arc::new(AtomicBool::new(false));
        let handler_handle = handle.clone();
        let handler_armed = Arc::clone(&armed);
        // A process has a single handler; failing to install one only
        // loses Ctrl-C.
        let _ = ctrlc::set_handler(move || {
            if handler_armed.load(Ordering::Relaxed) {
                handler_handle.interrupt();
            }
        });
        Interrupts { handle, armed }
    }

    /// Starts a chunk: a pending Ctrl-C from before does not stop it.
    fn arm(&self) {
        self.handle.clear();
        self.armed.store(true, Ordering::Relaxed);
    }

    /// Ends a chunk.
    fn disarm(&self) {
        self.armed.store(false, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_line_names_lua_release_and_copyright() {
        assert_eq!(
            version_line(),
            format!(
                "rust-lua {} (Lua 5.5.1)  Copyright (C) 1994-2026 Lua.org, PUC-Rio",
                rust_lua::VERSION
            )
        );
    }

    #[test]
    fn the_arg_table_has_negative_indices() {
        let argv: Vec<String> = ["rust-lua", "-e", "x", "script.lua", "a", "b"]
            .iter()
            .map(|argument| argument.to_string())
            .collect();
        let mut lua = Lua::new();
        create_arg_table(&mut lua, &argv, 3);
        let get = |lua: &mut Lua, index: i64| -> String {
            let table: rust_lua::Table = lua.get_global("arg").unwrap();
            table.get::<String>(lua, index).unwrap()
        };
        assert_eq!(get(&mut lua, 0), "script.lua");
        assert_eq!(get(&mut lua, -1), "x");
        assert_eq!(get(&mut lua, -2), "-e");
        assert_eq!(get(&mut lua, 1), "a");
        assert_eq!(get(&mut lua, 2), "b");
    }
}
