//! Tests of the `io` and `os` libraries (#13) that a snippet cannot do:
//! `os.exit`, which ends the process, and files that are never closed.
//!
//! `os.exit` runs in a child process: [`os_exit`] starts this test binary
//! again with only [`os_exit_child`] selected and the snippet in an
//! environment variable. The child writes to a file (standard output is
//! the test harness's), whose path is in another one.

use alloc::string::String;
use std::process::Command;

use super::super::State;
use super::{Outcome, load};
use crate::value::Value;

/// The snippet the child runs.
const CHILD_SRC: &str = "RUST_LUA_TEST_OS_EXIT_SRC";

/// The file the child's snippet writes, as `os.getenv("RUST_LUA_TEST_FILE")`.
const CHILD_FILE: &str = "RUST_LUA_TEST_FILE";

/// A state with `print` going to a buffer and all libraries open.
fn io_state() -> State {
    let mut state = super::buffered_state();
    super::open_libs(&mut state);
    state.open_io();
    state.open_os();
    state
}

/// A new temporary path, removed again by the caller.
fn temp_path(tag: &str) -> std::path::PathBuf {
    let (file, path) = super::super::iolib::create_temp().expect("a temporary file");
    drop(file);
    let _ = std::fs::remove_file(&path);
    path.with_extension(tag)
}

/// Runs the snippet of [`CHILD_SRC`] when this binary is started by
/// [`os_exit`]; otherwise does nothing.
#[test]
fn os_exit_child() {
    let Ok(src) = std::env::var(CHILD_SRC) else {
        return;
    };
    let mut state = io_state();
    let f = load(&mut state, &src);
    let result = state.call_function(Value::LuaFunction(f), &[]);
    panic!(
        "os.exit returned: {:?}",
        result.map_err(|e| state.error_message(&e))
    );
}

/// Runs `src` in a child process and returns its exit code and what it
/// wrote to the file.
fn run_child(src: &str) -> (Option<i32>, String) {
    let path = temp_path("exit");
    let exe = std::env::current_exe().expect("the test binary");
    let output = Command::new(exe)
        .args([
            "--exact",
            "vm::tests::io_process::os_exit_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_SRC, src)
        .env(CHILD_FILE, &path)
        .output()
        .expect("the child runs");
    let written = std::fs::read_to_string(&path).unwrap_or_default();
    let _ = std::fs::remove_file(&path);
    (output.status.code(), written)
}

#[test]
fn os_exit() {
    let open = r#"local f = assert(io.open(os.getenv("RUST_LUA_TEST_FILE"), "a"))"#;
    let cases: [(String, i32, &str); 8] = [
        ("os.exit()".into(), 0, ""),
        ("os.exit(true)".into(), 0, ""),
        ("os.exit(false)".into(), 1, ""),
        ("os.exit(3)".into(), 3, ""),
        ("os.exit(3.0, false)".into(), 3, ""),
        // A file nobody closed is flushed, as C's `exit` flushes streams.
        (
            alloc::format!("{open} f:write('buffered') os.exit(4)"),
            4,
            "buffered",
        ),
        // `close = true` closes the state: finalizers run.
        (
            alloc::format!(
                "setmetatable({{}}, {{__gc = function() {open} f:write('gc') f:close() end}}) os.exit(5, true)"
            ),
            5,
            "gc",
        ),
        // Without it, they do not.
        (
            alloc::format!(
                "setmetatable({{}}, {{__gc = function() {open} f:write('gc') f:close() end}}) os.exit(6)"
            ),
            6,
            "",
        ),
    ];
    for (src, code, written) in cases {
        assert_eq!(run_child(&src), (Some(code), written.into()), "for {src:?}");
    }
}

#[test]
fn os_exit_arguments_are_checked() {
    let mut state = io_state();
    let f = load(&mut state, "os.exit('x')");
    let e = state
        .call_function(Value::LuaFunction(f), &[])
        .expect_err("a bad argument");
    assert_eq!(
        String::from_utf8_lossy(&state.error_message(&e)),
        "stdin:1: bad argument #1 to 'exit' (number expected, got string)"
    );
}

/// A file that is collected without being closed is closed by `__gc`,
/// which flushes it.
#[test]
fn collected_file_is_flushed() {
    let path = temp_path("gc");
    let src = alloc::format!(
        r#"local name = {path:?}
do local f = io.open(name, "w"); f:write("collected") end
collectgarbage()
collectgarbage()
local f = io.open(name)
print(f:read("a"))
f:close()
os.remove(name)"#,
        path = path.to_string_lossy()
    );
    for mode in super::MODES {
        let outcome = super::run_mode(&src, mode, |state| {
            super::open_libs(state);
            state.open_io();
            state.open_os();
        });
        assert_eq!(
            outcome,
            Outcome {
                output: "collected\n".into(),
                error: None,
            },
            "{mode:?}"
        );
    }
}

/// A file still open when the state is dropped without running finalizers
/// is flushed by the `Drop` of its payload, and a pipe's process is waited
/// for. (The pipe is opened first: `io.popen` flushes every file.)
#[test]
fn dropped_state_flushes_its_files() {
    let path = temp_path("drop");
    let mut state = io_state();
    let src = alloc::format!(
        "P = io.popen('cat > /dev/null', 'w') P:write('x') F = io.open({path:?}, 'w') F:write('dropped')",
        path = path.to_string_lossy()
    );
    let f = load(&mut state, &src);
    state
        .call_function(Value::LuaFunction(f), &[])
        .expect("the snippet runs");
    assert_eq!(std::fs::read_to_string(&path).unwrap_or_default(), "");
    drop(state);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap_or_default(),
        "dropped"
    );
    let _ = std::fs::remove_file(&path);
}
