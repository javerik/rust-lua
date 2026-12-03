//! Tests of the standard streams redirected to callbacks (#63), the sinks
//! behind `Lua::set_stdout`, `set_stderr` and `set_stdin`.
//!
//! A snippet cannot drive the callbacks from `lua5.5`, so the expected text
//! of the read formats is what `lua5.5` prints for the same bytes on its
//! standard input. Every snippet runs in every collector mode.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use super::super::{CallbackInput, Input, Output, State, WarnOutput, WriteCallback};
use super::{GcMode, MODES};
use crate::value::Value;

/// A byte buffer a sink callback fills.
#[derive(Clone, Default)]
struct Sink(Rc<RefCell<Vec<u8>>>);

impl Sink {
    fn callback(&self) -> WriteCallback {
        let bytes = Rc::clone(&self.0);
        WriteCallback::new(move |b| bytes.borrow_mut().extend_from_slice(b))
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.borrow()).into_owned()
    }
}

/// A state in `mode` with every library the tests use and both output
/// streams on `out` and `err`.
fn new_state(mode: GcMode, out: &Sink, err: &Sink) -> State {
    let mut state = State {
        output: Output::Callback(out.callback()),
        warn_output: WarnOutput::Callback(err.callback()),
        ..State::default()
    };
    mode.apply(&mut state);
    super::open_libs(&mut state);
    state.open_io();
    state.open_os();
    state.open_debug();
    state
}

/// Runs `src` in `state`, which must not fail.
#[track_caller]
fn run(state: &mut State, src: &str) {
    let f = super::load(state, src);
    if let Err(e) = state.call_function(Value::LuaFunction(f), &[]) {
        panic!(
            "{src:?} failed: {}",
            String::from_utf8_lossy(&state.error_message(&e))
        );
    }
}

/// Runs `src` in every mode, with `chunks` as standard input; each mode's
/// standard output and error must be `out` and `err`.
#[track_caller]
fn check(src: &str, chunks: &[&[u8]], out: &str, err: &str) {
    for mode in MODES {
        let (o, e) = (Sink::default(), Sink::default());
        let mut state = new_state(mode, &o, &e);
        let mut rest: Vec<Vec<u8>> = chunks.iter().rev().map(|c| c.to_vec()).collect();
        state.debug_input = Input::Callback(CallbackInput::new(move || rest.pop()));
        run(&mut state, src);
        assert_eq!(o.text(), out, "stdout of {src:?} in {mode:?}");
        assert_eq!(e.text(), err, "stderr of {src:?} in {mode:?}");
    }
}

#[test]
fn output_keeps_its_order_across_functions() {
    check(
        r#"print("a", 1)
io.write("b", 2, "\n")
io.stdout:write("c\n")
print(io.stdout:flush(), io.flush())
print(io.stdout:setvbuf("no"), io.stdout:setvbuf("full", 1024), io.stdout:setvbuf("line"))
io.write("d") print("e") io.stdout:write("f\n")"#,
        &[],
        "a\t1\nb2\nc\ntrue\ttrue\ntrue\ttrue\ttrue\nde\nf\n",
        "",
    );
}

#[test]
fn error_output_gets_warnings_and_stderr() {
    check(
        r#"warn("@on")
warn("careful")
io.stderr:write("oops\n")
print(io.stderr:flush())
warn("a", "b")"#,
        &[],
        "true\n",
        "Lua warning: careful\noops\nLua warning: ab\n",
    );
}

/// The bytes of the read-format test: the same as the `check_stdin` tests
/// of `iolib.rs`.
const READ_INPUT: &[u8] = b"first line\n  42 0x1F -3.5e2 .5 nan\nsecond\n\nlast without newline";

const READ_SRC: &str = r#"print(io.read("l"))
print(io.read("n", "n", "n", "n"))
print(io.read("n"))
print(io.read("L"))
print(io.read(3), io.read(0))
print(io.read("L"))
print(io.read("l"))
print(io.stdin:read(4))
for l in io.lines() do print(l) end
print(io.read("a"))
print(io.read("l"), io.read(0), io.read("n"))
print(io.read("a"))"#;

const READ_OUTPUT: &str = concat!(
    "first line\n",
    "42\t31\t-350.0\t0.5\n",
    "nil\n",
    "nan\n\n",
    "sec\t\n",
    "ond\n\n",
    "\n",
    "last\n",
    " without newline\n",
    "\n",
    "nil\tnil\tnil\n",
    "\n",
);

#[test]
fn every_read_format_with_one_chunk() {
    check(READ_SRC, &[READ_INPUT], READ_OUTPUT, "");
}

#[test]
fn every_read_format_with_line_chunks() {
    let lines: Vec<&[u8]> = READ_INPUT.split_inclusive(|&c| c == b'\n').collect();
    check(READ_SRC, &lines, READ_OUTPUT, "");
}

#[test]
fn every_read_format_with_one_byte_chunks() {
    let bytes: Vec<&[u8]> = READ_INPUT.chunks(1).collect();
    check(READ_SRC, &bytes, READ_OUTPUT, "");
}

#[test]
fn empty_chunks_are_skipped() {
    check(
        r#"print(io.read("l")) print(io.read("L"))"#,
        &[b"", b"x\n", b"", b"", b"y\n"],
        "x\ny\n\n",
        "",
    );
}

#[test]
fn end_of_input_is_permanent() {
    let (o, e) = (Sink::default(), Sink::default());
    let mut state = new_state(GcMode::Stress, &o, &e);
    let calls = Rc::new(RefCell::new(0));
    let counter = Rc::clone(&calls);
    state.debug_input = Input::Callback(CallbackInput::new(move || {
        *counter.borrow_mut() += 1;
        None
    }));
    run(
        &mut state,
        r#"print(io.read("l")) print(io.read("n")) print(io.read("a"))"#,
    );
    assert_eq!(o.text(), "nil\nnil\n\n");
    assert_eq!(*calls.borrow(), 1);
}

#[test]
fn debug_debug_reads_the_callback() {
    check(
        r#"debug.debug() print("after", x)"#,
        &[b"x = ", b"1\nprint(2)\n", b"cont\n"],
        "2\nafter\t1\n",
        "lua_debug> lua_debug> lua_debug> ",
    );
}

#[test]
fn debug_debug_cuts_long_lines() {
    // `fgets` with a buffer of 250 reads 249 bytes; the rest is the next
    // command.
    let mut chunk = alloc::vec![b' '; 249];
    chunk.extend_from_slice(b"print(1)\ncont\n");
    check(
        "debug.debug()",
        &[&chunk],
        "1\n",
        "lua_debug> lua_debug> lua_debug> ",
    );
}

#[cfg(unix)]
mod child_processes {
    use alloc::format;

    use super::*;

    #[test]
    fn os_execute_output_is_captured() {
        check(
            r#"print(os.execute("echo out; echo err >&2; exit 3"))
print("after")"#,
            &[],
            "out\nnil\texit\t3\nafter\n",
            "err\n",
        );
    }

    #[test]
    fn os_execute_gets_a_null_stdin_when_redirected() {
        check(
            r#"print(os.execute("cat; echo done"))"#,
            &[b"never read\n"],
            "done\ntrue\texit\t0\n",
            "",
        );
    }

    #[test]
    fn os_execute_does_not_wait_for_background_processes() {
        let start = std::time::Instant::now();
        check(
            r#"print(os.execute("sleep 5 &"))"#,
            &[],
            "true\texit\t0\n",
            "",
        );
        assert!(start.elapsed() < core::time::Duration::from_secs(15));
    }

    #[test]
    fn popen_write_output_is_captured_on_close() {
        check(
            r#"local p = io.popen("cat; echo err >&2; exit 2", "w")
p:write("through\n")
print(p:close())
print("after")"#,
            &[],
            "through\nnil\texit\t2\nafter\n",
            "err\n",
        );
    }

    #[test]
    fn popen_write_with_much_output_does_not_deadlock() {
        let size = 300 * 1024;
        let src = format!(
            r#"local p = io.popen("cat", "w")
local line = string.rep("x", 1023) .. "\n"
for _ = 1, {} do p:write(line) p:flush() end
print(p:close())"#,
            size / 1024
        );
        let (o, e) = (Sink::default(), Sink::default());
        let mut state = new_state(GcMode::Normal, &o, &e);
        run(&mut state, &src);
        let text = o.text();
        assert_eq!(text.len(), size + "true\texit\t0\n".len());
        assert!(text.ends_with("true\texit\t0\n"));
    }

    #[test]
    fn popen_read_is_unchanged() {
        check(
            r#"local p = io.popen("echo piped")
print(p:read("a"))
print(p:close())"#,
            &[],
            "piped\n\ntrue\texit\t0\n",
            "",
        );
    }

    #[test]
    fn popen_write_collected_without_close_is_captured() {
        check(
            r#"do local p = io.popen("echo collected", "w") end
collectgarbage()
collectgarbage()
print("after")"#,
            &[],
            "collected\nafter\n",
            "",
        );
    }
}
