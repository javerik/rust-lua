//! Integration tests of the `rust-lua` binary.
//!
//! Every expected string is what `lua5.5` prints for the same invocation
//! (the program name aside, which is the name the binary was called by).
//! The REPL prompts are the C fallback of `lua.c` (`LUA_READLINELIB` set to
//! a missing library, so the system `lua5.5` does not load readline and
//! echo the input from a pipe).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

/// What the binary wrote and its exit code.
#[derive(Debug, PartialEq, Eq)]
struct Output {
    stdout: String,
    stderr: String,
    code: i32,
}

/// The environment variables that would change the interpreter's
/// behaviour; the tests control them one by one.
const ENVIRONMENT: [&str; 8] = [
    "LUA_INIT",
    "LUA_INIT_5_5",
    "LUA_PATH",
    "LUA_PATH_5_5",
    "LUA_CPATH",
    "LUA_CPATH_5_5",
    "LUA_READLINELIB",
    "RUST_LUA_MEMORY_LIMIT",
];

/// A command for the binary with a clean environment and `argv[0]` set to
/// `rust-lua`.
fn build(args: &[&str], env: &[(&str, &str)], dir: Option<&Path>) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rust-lua"));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.arg0("rust-lua");
    }
    for name in ENVIRONMENT {
        command.env_remove(name);
    }
    command.args(args);
    for (name, value) in env {
        command.env(name, value);
    }
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    command
}

/// Runs the binary with `args` and `stdin`.
fn run(args: &[&str], stdin: &str) -> Output {
    run_with(build(args, &[], None), stdin)
}

/// Runs a prepared command with `stdin`.
fn run_with(mut command: Command, stdin: &str) -> Output {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().expect("cannot start rust-lua");
    // A child that never reads stdin (`-v`, a script file) may exit before the write finishes;
    // the broken pipe is then expected, not a test failure.
    match child
        .stdin
        .take()
        .expect("stdin is piped")
        .write_all(stdin.as_bytes())
    {
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => {
            panic!("cannot write the child's stdin: {error}")
        }
        _ => {}
    }
    let output = child.wait_with_output().expect("cannot wait for rust-lua");
    Output {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        code: output.status.code().unwrap_or(-1),
    }
}

/// A fresh directory for a test's files.
fn temp_dir() -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "rust-lua-cli-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("cannot create the temporary directory");
    dir
}

/// The version line, which `-v`, `-i` and the interactive mode print.
const VERSION: &str = "rust-lua 2.1.0 (Lua 5.5.1)  Copyright (C) 1994-2026 Lua.org, PUC-Rio\n";

/// The usage message of `print_usage` with `rust-lua` as the program name.
const USAGE: &str = "usage: rust-lua [options] [script [args]]
Available options are:
  -e stat   execute string 'stat'
  -i        enter interactive mode after executing 'script'
  -l mod    require library 'mod' into global 'mod'
  -l g=mod  require library 'mod' into global 'g'
  -v        show version information
  -E        ignore environment variables
  -W        turn warnings on
  --        stop handling options
  -         stop handling options and execute stdin
";

#[test]
fn version() {
    assert_eq!(
        run(&["-v"], ""),
        Output {
            stdout: VERSION.into(),
            stderr: String::new(),
            code: 0,
        }
    );
}

#[test]
fn version_does_not_run_stdin() {
    let output = run(&["-v"], "print('not run')\n");
    assert_eq!(output.stdout, VERSION);
    assert_eq!(output.code, 0);
}

#[test]
fn executes_statements_in_order() {
    let output = run(&["-eprint('one')", "-e", "print('two')"], "");
    assert_eq!(output.stdout, "one\ntwo\n");
    assert_eq!(output.stderr, "");
    assert_eq!(output.code, 0);
}

#[test]
fn bad_options_print_the_usage() {
    let output = run(&["-Z"], "");
    assert_eq!(
        output.stderr,
        format!("rust-lua: unrecognized option '-Z'\n{USAGE}")
    );
    assert_eq!(output.code, 1);

    let output = run(&["-e"], "");
    assert_eq!(
        output.stderr,
        format!("rust-lua: '-e' needs argument\n{USAGE}")
    );
    assert_eq!(output.code, 1);

    let output = run(&["-l"], "");
    assert_eq!(
        output.stderr,
        format!("rust-lua: '-l' needs argument\n{USAGE}")
    );
    assert_eq!(output.code, 1);

    let output = run(&["--x"], "");
    assert_eq!(
        output.stderr,
        format!("rust-lua: unrecognized option '--x'\n{USAGE}")
    );
    assert_eq!(output.code, 1);
}

/// `--tui` (not a `lua.c` option) counts only as the first argument; elsewhere it is an
/// unknown option, as in `lua5.5`.
#[test]
fn tui_is_an_unknown_option_after_the_first_argument() {
    let output = run(&["-v", "--tui"], "");
    assert_eq!(output.stdout, "");
    assert_eq!(
        output.stderr,
        format!("rust-lua: unrecognized option '--tui'\n{USAGE}")
    );
    assert_eq!(output.code, 1);
}

/// The full-screen interface needs a terminal on standard input and output; the tests pipe
/// both. The options after `--tui` are still checked first.
#[cfg(feature = "tui")]
#[test]
fn tui_needs_a_terminal() {
    let output = run(&["--tui", "-e", "print(1)"], "");
    assert_eq!(
        output,
        Output {
            stdout: String::new(),
            stderr: "rust-lua: --tui needs a terminal\n".to_string(),
            code: 1,
        }
    );

    let output = run(&["--tui", "-Z"], "");
    assert_eq!(
        output.stderr,
        format!("rust-lua: unrecognized option '-Z'\n{USAGE}")
    );
    assert_eq!(output.code, 1);
}

/// Without the `tui` feature, `--tui` is the usage error of an unknown option, plus the
/// reason (`cargo xtask ci test` runs this in its build without default features).
#[cfg(not(feature = "tui"))]
#[test]
fn tui_needs_the_tui_feature() {
    let output = run(&["--tui", "-e", "print(1)"], "");
    assert_eq!(
        output,
        Output {
            stdout: String::new(),
            stderr: format!(
                "rust-lua: unrecognized option '--tui'\n{USAGE}\
                 rust-lua: built without TUI support (the 'tui' feature)\n"
            ),
            code: 1,
        }
    );
}

#[test]
fn the_arg_table_has_negative_indices() {
    let dir = temp_dir();
    std::fs::write(
        dir.join("script.lua"),
        "print(arg[-3], arg[-2], arg[-1], arg[0], arg[1], arg[2], ...)\n",
    )
    .unwrap();
    let output = run_with(
        build(&["-e", "x = 1", "script.lua", "a", "b"], &[], Some(&dir)),
        "",
    );
    assert_eq!(
        output.stdout,
        "rust-lua\t-e\tx = 1\tscript.lua\ta\tb\ta\tb\n"
    );
    assert_eq!(output.code, 0);
}

#[test]
fn a_script_runs_the_file() {
    let dir = temp_dir();
    std::fs::write(dir.join("hello.lua"), "print('hello')\n").unwrap();
    let output = run_with(build(&["hello.lua"], &[], Some(&dir)), "");
    assert_eq!(output.stdout, "hello\n");
    assert_eq!(output.code, 0);
}

/// A script file may be a binary chunk, after an optional BOM and `#` line,
/// as `luaL_loadfilex` reads it (`main.lua:461-463`); so may `LUA_INIT=@file`.
#[test]
fn binary_script_files_run() {
    let dir = temp_dir();
    let output = run_with(
        build(
            &[
                "-e",
                "io.open('plain.luac', 'wb'):write(string.dump(load('print(3, ...)'))):close()",
            ],
            &[],
            Some(&dir),
        ),
        "",
    );
    assert_eq!(output.stderr, "");
    let chunk = std::fs::read(dir.join("plain.luac")).unwrap();
    let with_comment = [&b"#comment\n"[..], &chunk].concat();
    let with_bom = [&b"\xEF\xBB\xBF#!/usr/bin/env rust-lua\n"[..], &chunk].concat();
    std::fs::write(dir.join("comment.luac"), with_comment).unwrap();
    std::fs::write(dir.join("bom.luac"), with_bom).unwrap();
    for script in ["plain.luac", "comment.luac", "bom.luac"] {
        let output = run_with(build(&[script, "a"], &[], Some(&dir)), "");
        assert_eq!(output.stdout, "3\ta\n", "{script}");
        assert_eq!(output.stderr, "", "{script}");
        assert_eq!(output.code, 0, "{script}");
    }
    let output = run_with(
        build(&["-e", ""], &[("LUA_INIT", "@comment.luac")], Some(&dir)),
        "",
    );
    assert_eq!(output.stdout, "3\n");
    assert_eq!(output.code, 0);
}

#[test]
fn stdin_runs_when_there_is_no_script() {
    let output = run(&[], "print(6 * 7)\n");
    assert_eq!(output.stdout, "42\n");
    assert_eq!(output.code, 0);

    let output = run(&["-"], "print('dash')\n");
    assert_eq!(output.stdout, "dash\n");
    assert_eq!(output.code, 0);

    // `-- -` is the file named `-`, as `handle_script` reads `argv[-1]`.
    let output = run(&["--", "-"], "print('not run')\n");
    assert_eq!(
        output.stderr,
        "rust-lua: cannot open -: No such file or directory\n"
    );
    assert_eq!(output.code, 1);
}

#[test]
fn stdin_arg_table_without_a_script() {
    let output = run(&[], "print(arg[0], arg[1])\n");
    assert_eq!(output.stdout, "rust-lua\tnil\n");
    assert_eq!(output.code, 0);
}

#[test]
fn a_missing_script_is_an_error() {
    let output = run(&["no-such-script.lua"], "");
    assert_eq!(
        output.stderr,
        "rust-lua: cannot open no-such-script.lua: No such file or directory\n"
    );
    assert_eq!(output.code, 1);
}

#[test]
fn memory_limit_from_the_environment() {
    let grow = "local t = {} for i = 1, 1e6 do t[i] = i end print(#t)";
    let output = run(&["-e", grow], "");
    assert_eq!((output.stdout.as_str(), output.code), ("1000000\n", 0));

    // 1 MiB is enough to start the interpreter but not for a million slots.
    let limited = |value: &str, args: &[&str]| {
        run_with(build(args, &[("RUST_LUA_MEMORY_LIMIT", value)], None), "")
    };
    let output = limited("1048576", &["-e", grow]);
    assert_eq!(output.stderr, "rust-lua: not enough memory\n");
    assert_eq!(output.code, 1);
    let output = limited("1048576", &["-e", "print(pcall(string.rep, 'x', 1 << 21))"]);
    assert_eq!(output.stdout, "false\tnot enough memory\n");
    // `-E` ignores only the `LUA_*` variables.
    let output = limited("1048576", &["-E", "-e", grow]);
    assert_eq!(output.stderr, "rust-lua: not enough memory\n");

    let output = limited("256M", &["-e", "print(1)"]);
    assert_eq!(
        output.stderr,
        "rust-lua: invalid RUST_LUA_MEMORY_LIMIT value '256M' (expected a number of bytes)\n"
    );
    assert_eq!((output.stdout.as_str(), output.code), ("", 1));
}

#[test]
fn syntax_and_runtime_errors_match_the_reference() {
    let output = run(&["-e", "local"], "");
    assert_eq!(
        output.stderr,
        "rust-lua: (command line):1: <name> expected near <eof>\n"
    );
    assert_eq!(output.code, 1);

    let output = run(&["-e", "local t; return t.x"], "");
    assert_eq!(
        output.stderr,
        "rust-lua: (command line):1: attempt to index a nil value (local 't')
stack traceback:
\t(command line):1: in main chunk
\t[C]: in ?
"
    );
    assert_eq!(output.code, 1);
}

#[test]
fn an_error_object_with_tostring_is_the_message() {
    let output = run(
        &[
            "-e",
            "error(setmetatable({}, {__tostring = function() return 'CUSTOM' end}))",
        ],
        "",
    );
    assert_eq!(output.stderr, "rust-lua: CUSTOM\n");
    assert_eq!(output.code, 1);
}

#[test]
fn an_error_object_without_tostring_names_its_type() {
    let output = run(&["-e", "error({})"], "");
    assert_eq!(
        output.stderr,
        "rust-lua: (error object is a table value)
stack traceback:
\t[C]: in global 'error'
\t(command line):1: in main chunk
\t[C]: in ?
"
    );
    assert_eq!(output.code, 1);
}

#[test]
fn warnings_are_off_unless_asked_for() {
    let output = run(&["-e", "warn('quiet')"], "");
    assert_eq!(output.stderr, "");
    assert_eq!(output.code, 0);

    let output = run(&["-W", "-e", "warn('loud')"], "");
    assert_eq!(output.stderr, "Lua warning: loud\n");
    assert_eq!(output.code, 0);

    // `-W` has an order: it turns warnings on for the statements after it.
    let output = run(&["-e", "warn('quiet')", "-W", "-e", "warn('loud')"], "");
    assert_eq!(output.stderr, "Lua warning: loud\n");
}

/// The version line ends in the copyright, and the statements of `-e` run
/// after it (`main.lua:472-474`).
#[test]
fn version_line_before_statements() {
    let output = run(&["-v", "-eprint'hello'"], "");
    assert_eq!(output.stdout, format!("{VERSION}hello\n"));
    assert_eq!(output.code, 0);
}

/// `LUA_READLINELIB` names a readline library rust-lua cannot load: the REPL
/// warns as `lua.c` does (through the warning system) and reads plain
/// lines; `-E` ignores the variable (`main.lua:200-212`).
#[test]
fn readline_library_warning() {
    let env = [("LUA_READLINELIB", "xuxu"), ("LUA_INIT", "warn('@allow')")];
    let output = run_with(build(&["-W", "-i"], &env, None), "print(1)\n");
    assert_eq!(output.stdout, format!("{VERSION}> 1\n> \n"));
    assert_eq!(
        output.stderr,
        "Lua warning: unable to load readline library 'xuxu'\n"
    );
    assert_eq!(output.code, 0);

    let output = run_with(build(&["-E", "-W", "-i"], &env, None), "print(2)\n");
    assert_eq!(output.stdout, format!("{VERSION}> 2\n> \n"));
    assert_eq!(output.stderr, "");

    // Without `-W` warnings are off, so nothing is printed.
    let output = run_with(
        build(&["-i"], &[("LUA_READLINELIB", "xuxu")], None),
        "print(3)\n",
    );
    assert_eq!(output.stdout, format!("{VERSION}> 3\n> \n"));
    assert_eq!(output.stderr, "");

    // An empty name warns as well, as in the reference.
    let output = run_with(
        build(&["-W", "-i"], &[("LUA_READLINELIB", "")], None),
        "print(4)\n",
    );
    assert_eq!(output.stdout, format!("{VERSION}> 4\n> \n"));
    assert_eq!(
        output.stderr,
        "Lua warning: unable to load readline library ''\n"
    );
}

#[test]
fn libraries_are_required_into_globals() {
    let dir = temp_dir();
    std::fs::write(dir.join("m.lua"), "return {v = 42}\n").unwrap();
    std::fs::write(dir.join("m-x.lua"), "return 'suffixed'\n").unwrap();
    let path = format!("{}/?.lua", dir.display());

    let output = run_with(
        build(
            &["-l", "m", "-e", "print(m.v)"],
            &[("LUA_PATH", &path)],
            None,
        ),
        "",
    );
    assert_eq!(output.stdout, "42\n");
    assert_eq!(output.code, 0);

    let output = run_with(
        build(
            &["-lg=m", "-e", "print(g.v, m)"],
            &[("LUA_PATH", &path)],
            None,
        ),
        "",
    );
    assert_eq!(output.stdout, "42\tnil\n");
    assert_eq!(output.code, 0);

    // A `-` in a bare module name is a version suffix: the global loses it.
    let output = run_with(
        build(
            &["-l", "m-x", "-e", "print(m)"],
            &[("LUA_PATH", &path)],
            None,
        ),
        "",
    );
    assert_eq!(output.stdout, "suffixed\n");
    assert_eq!(output.code, 0);
}

#[test]
fn a_failed_require_has_a_traceback() {
    let output = run(&["-l", "no_such_module_here"], "");
    assert!(
        output
            .stderr
            .starts_with("rust-lua: module 'no_such_module_here' not found:\n")
    );
    assert!(
        output
            .stderr
            .ends_with("stack traceback:\n\t[C]: in function 'require'\n\t[C]: in ?\n")
    );
    assert_eq!(output.code, 1);
}

#[test]
fn luainit_runs_unless_environment_is_ignored() {
    let output = run_with(
        build(
            &["-e", "print('body')"],
            &[("LUA_INIT", "print('init')")],
            None,
        ),
        "",
    );
    assert_eq!(output.stdout, "init\nbody\n");

    // `LUA_INIT_5_5` wins over `LUA_INIT`.
    let output = run_with(
        build(
            &["-e", "print('body')"],
            &[
                ("LUA_INIT_5_5", "print('init55')"),
                ("LUA_INIT", "print('init')"),
            ],
            None,
        ),
        "",
    );
    assert_eq!(output.stdout, "init55\nbody\n");

    let output = run_with(
        build(
            &["-E", "-e", "print('body')"],
            &[("LUA_INIT", "print('init')")],
            None,
        ),
        "",
    );
    assert_eq!(output.stdout, "body\n");
}

#[test]
fn environment_is_ignored_with_e() {
    let dir = temp_dir();
    let path = format!("{}/?.lua", dir.display());
    let env = [("LUA_PATH", path.as_str())];

    let ignored = run_with(
        build(
            &[
                "-E",
                "-e",
                "print(package.path:find('rust-lua-cli-', 1, true))",
            ],
            &env,
            None,
        ),
        "",
    );
    assert_eq!(ignored.stdout, "nil\n");
    assert_eq!(ignored.code, 0);

    let used = run_with(
        build(
            &[
                "-e",
                "print(package.path:find('rust-lua-cli-', 1, true) ~= nil)",
            ],
            &env,
            None,
        ),
        "",
    );
    assert_eq!(used.stdout, "true\n");
}

#[test]
fn repl_prints_results_and_prompts() {
    let output = run(&["-i"], "print(1)\n1+1\n");
    assert_eq!(output.stdout, format!("{VERSION}> 1\n> 2\n> \n"));
    assert_eq!(output.stderr, "");
    assert_eq!(output.code, 0);
}

#[test]
fn repl_continues_incomplete_statements() {
    let output = run(&["-i"], "for i = 1, 2 do\nprint(i)\nend\n");
    assert_eq!(output.stdout, format!("{VERSION}> >> >> 1\n2\n> \n"));
    assert_eq!(output.stderr, "");
    assert_eq!(output.code, 0);
}

#[test]
fn repl_warns_about_locals_and_reports_without_the_program_name() {
    let output = run(&["-i"], "local x = 1\nlocal t; return t.x\n");
    assert_eq!(
        output.stderr,
        "warning: locals do not survive across lines in interactive mode
warning: locals do not survive across lines in interactive mode
stdin:1: attempt to index a nil value (local 't')
stack traceback:
\tstdin:1: in main chunk
\t[C]: in ?
"
    );
    assert_eq!(output.stdout, format!("{VERSION}> > > \n"));
    assert_eq!(output.code, 0);
}

#[test]
fn repl_runs_after_the_script() {
    let dir = temp_dir();
    std::fs::write(dir.join("script.lua"), "print('script')\n").unwrap();
    let output = run_with(
        build(&["-i", "script.lua"], &[], Some(&dir)),
        "print('repl')\n",
    );
    assert_eq!(output.stdout, format!("{VERSION}script\n> repl\n> \n"));
    assert_eq!(output.code, 0);
}

#[test]
fn repl_ends_at_end_of_input_with_a_newline() {
    let output = run(&["-i"], "");
    assert_eq!(output.stdout, format!("{VERSION}> \n"));
    assert_eq!(output.code, 0);
}

#[cfg(unix)]
#[test]
fn ctrl_c_interrupts_running_code() {
    use std::time::Duration;

    let child = build(&["-e", "while true do end"], &[], None)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("cannot start rust-lua");
    std::thread::sleep(Duration::from_millis(500));
    let status = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("cannot run kill");
    assert!(status.success(), "kill failed");
    let output = child.wait_with_output().expect("cannot wait for rust-lua");
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "rust-lua: interrupted!
stack traceback:
\t(command line):1: in main chunk
\t[C]: in ?
"
    );
    assert_eq!(output.status.code(), Some(1));
}

/// Runs `src` from stdin with warnings on, as `lua5.5 -W - < file` does.
fn run_closing(src: &str) -> Output {
    run(&["-W", "-"], src)
}

/// `os.exit(…, true)` closes the main chunk's pending to-be-closed variables
/// with a `nil` error before it exits (`main.lua:490-501`, #56).
#[test]
fn closing_the_state_closes_pending_variables() {
    let output = run_closing(
        "local x <close> = setmetatable({},
      {__close = function (self, err)
                   assert(err == nil)
                   print(\"Ok\")
                 end})
local e1 <close> = setmetatable({}, {__close = function () print(120) end})
os.exit(true, true)
",
    );
    assert_eq!(
        output,
        Output {
            stdout: "120\nOk\n".into(),
            stderr: String::new(),
            code: 0,
        }
    );
}

/// An error in a `__close` while the state closes is the error argument of
/// the next one, without a message handler, and the last one is dropped
/// without a warning (`luaD_closeprotected` in `close_state`, #56).
#[test]
fn closing_errors_pass_to_the_next_close_and_are_dropped() {
    let output = run_closing(
        "local x <close> = setmetatable({},{__close=function(_,e) print(\"x\",e) end})
local y <close> = setmetatable({},{__close=function(_,e) print(\"y\",type(e)) error(\"boom\") end})
local z <close> = setmetatable({},{__close=function(_,e) print(\"z\",e) error({}) end})
os.exit(3, true)
",
    );
    assert_eq!(
        output,
        Output {
            stdout: "z\tnil\ny\ttable\nx\tstdin:2: boom\n".into(),
            stderr: String::new(),
            code: 3,
        }
    );
}

/// Only the main thread is closed, also when a coroutine calls `os.exit`,
/// and the finalizers run on it (`lua_close` uses `mainthread`, #56).
#[test]
fn closing_from_a_coroutine_closes_the_main_thread() {
    let output = run_closing(
        "collectgarbage\"stop\"
local m <close> = setmetatable({},{__close=function(_,e) print(\"main close\", e, select(2, coroutine.running())) end})
g = setmetatable({}, {__gc=function() print(\"gc\", select(2, coroutine.running())) end})
coroutine.wrap(function() local c <close> = setmetatable({},{__close=function() print(\"co close\") end}) os.exit(0,true) end)()
",
    );
    assert_eq!(output.stdout, "main close\tnil\ttrue\ngc\ttrue\n");
    assert_eq!((output.stderr.as_str(), output.code), ("", 0));
}

/// A finalizer that calls `os.exit(…, true)` while the state closes does not
/// lose the finalizers still pending; an object created then gets none, and
/// the collector cannot run (`main.lua:321-360`, #56).
#[test]
fn a_finalizer_closing_the_state_keeps_the_pending_finalizers() {
    let output = run_closing(
        "collectgarbage\"stop\"
print(\"creating 1\")
setmetatable({}, {__gc = function () print(1) end})
print(\"creating 2\")
setmetatable({}, {__gc = function ()
  print(\"2\")
  print(\"creating 3\")
  setmetatable({}, {__gc = function () print(3) end})
  print(collectgarbage() or false)
  os.exit(0, true)
end})
",
    );
    assert_eq!(
        output.stdout,
        "creating 1\ncreating 2\n2\ncreating 3\nfalse\n1\n"
    );
    assert_eq!((output.stderr.as_str(), output.code), ("", 0));
}

/// The nested close of a finalizer also closes the finalizer's own
/// to-be-closed variables; the collector still runs while the outer close
/// closes the main chunk's variables (#56).
#[test]
fn a_nested_close_closes_the_running_finalizer_variables() {
    let output = run_closing(
        "collectgarbage\"stop\"
a = setmetatable({}, {__gc=function() print(\"gc a\") end})
b = setmetatable({}, {__gc=function() local w <close> = setmetatable({},{__close=function(_,e) print(\"w\", e) end}); print(\"gc b\"); os.exit(0,true) end})
local x <close> = setmetatable({},{__close=function(_,e) print(\"x\",e, collectgarbage(\"count\") > 0) end})
os.exit(0,true)
",
    );
    assert_eq!(output.stdout, "x\tnil\ttrue\ngc b\nw\tnil\ngc a\n");
    assert_eq!((output.stderr.as_str(), output.code), ("", 0));
}
