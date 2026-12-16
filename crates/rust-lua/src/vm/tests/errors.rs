//! Tests of errors, messages, tracebacks, protected calls and
//! continuations (#37).
//!
//! # Runners
//!
//! [`check_cli`] runs a snippet the way the standalone interpreter runs a
//! script, so that the expected strings are exactly what `lua5.5 -`
//! prints: the chunk is called by a Rust function (like `pmain` in
//! `lua.c`, which shows as `[C]: in ?` at the bottom of tracebacks and
//! makes the C-call count the same) in a protected call with a message
//! handler that adds a traceback (`msghandler`). The expected error is
//! all of what `lua5.5` writes to standard error, without the `lua5.5: `
//! prefix and the final newline. Besides `print` and `assert`, the
//! snippets use `pcall`, `xpcall`, `error`, the `coroutine` and `debug`
//! libraries (#15), and a test version of `setmetatable`.
//! `registry._LOADED` holds the loaded libraries, so tracebacks and
//! argument errors find global names as with the standard libraries.
//!
//! [`check_interrupt`] tests continuations: the snippet runs in a
//! coroutine, and the test function `interrupt(...)` yields to the runner,
//! which prints `--interrupt--` and resumes it, after which `interrupt`
//! returns its arguments. `ccall(f, ...)` calls `f` from Rust without a
//! continuation. The expected strings are what `lua5.5` prints for the
//! same snippet in a coroutine whose yields are resumed the same way, with
//! `interrupt` as `coroutine.yield` and `ccall` calling `f` through
//! `string.gsub` (see [`INTERRUPT_REFERENCE`]).

use alloc::string::String;
use alloc::vec::Vec;

use super::{CHUNK, Outcome};
use crate::compile::compile;
use crate::lex::Lexer;
use crate::parse::parse;
use crate::value::{KStatus, RustFunction, Value};
use crate::vm::coroutine::CoStatus;
use crate::vm::{LuaError, Output, State};

/// The `lua5.5` program that gives the expected output of an interrupt
/// test: the snippet replaces `SNIPPET`, on the first line, so the line
/// numbers stay the same.
#[allow(dead_code)]
const INTERRUPT_REFERENCE: &str = r#"interrupt = coroutine.yield ccall = function(f, ...) local a = table.pack(...) local r string.gsub("x", "x", function() r = table.pack(f(table.unpack(a, 1, a.n))) end) return table.unpack(r, 1, r.n) end local co = coroutine.create(function() SNIPPET
end) local args = {n = 0} while true do local r = table.pack(coroutine.resume(co, table.unpack(args, 1, args.n))) if coroutine.status(co) == "dead" then if not r[1] then error(r[2], 0) end break end print("--interrupt--") args = table.pack(table.unpack(r, 2, r.n)) end"#;

/// A new state with the test functions, writing to a buffer.
fn new_state(stress: bool) -> State {
    let mut state = State {
        output: Output::Buffer(Vec::new()),
        gc_stress: stress,
        ..State::default()
    };
    state.register("setmetatable", set_metatable);
    state.register("interrupt", interrupt);
    state.register("ccall", ccall);
    state.open_debug();
    state
}

/// Compiles `src` and loads it into `state`.
fn load(state: &mut State, src: &str) -> Value {
    let block = match parse(Lexer::new(src.as_bytes(), CHUNK)) {
        Ok(block) => block,
        Err(err) => panic!("parse error for {src:?}: {err}"),
    };
    let proto = match compile(&block, CHUNK) {
        Ok(proto) => proto,
        Err(err) => panic!("compile error for {src:?}: {err}"),
    };
    Value::LuaFunction(state.load(proto))
}

/// What the state printed.
fn output(state: &State) -> String {
    let Output::Buffer(buf) = &state.output else {
        unreachable!("the output is a buffer")
    };
    String::from_utf8_lossy(buf).into_owned()
}

/// Checks that the state is back at its base frame.
#[track_caller]
fn assert_clean(state: &State, src: &str) {
    assert_eq!(state.thread.frames.len(), 1, "frames left for {src:?}");
    assert_eq!(state.thread.top, 1, "values left for {src:?}");
    assert!(state.thread.open_upvals.is_empty(), "open upvalues left");
    assert!(state.thread.tbc.is_empty(), "pending closes left");
    assert_eq!(state.thread.n_ccalls, 0, "C calls left for {src:?}");
    assert_eq!(state.thread.nny, 1, "non-yieldable calls left for {src:?}");
    assert_eq!(state.thread.errfunc, 0, "message handler left for {src:?}");
}

// ----------------------------------------------------------------------
// The standalone interpreter
// ----------------------------------------------------------------------

/// Runs `src` like `lua5.5 -` runs standard input, after `setup` opened
/// any further libraries.
fn run_cli(src: &str, stress: bool, setup: fn(&mut State)) -> Outcome {
    let mut state = new_state(stress);
    setup(&mut state);
    let chunk = load(&mut state, src);
    let pmain = state.heap.alloc(RustFunction::new(pmain));
    let results = state
        .call_function(Value::RustFunction(pmain), &[Value::Nil, chunk])
        .unwrap_or_else(|e| panic!("pmain failed for {src:?}: {e:?}"));
    let error = match results[..] {
        [Value::Boolean(true)] => None,
        [Value::String(s), Value::Boolean(false)] => {
            Some(String::from_utf8_lossy(state.heap.get(s).unwrap().as_bytes()).into_owned())
        }
        _ => panic!("unexpected pmain results {results:?}"),
    };
    assert_clean(&state, src);
    Outcome {
        output: output(&state),
        error,
    }
}

/// `pmain` and `docall` of `lua.c`: calls the chunk (argument 2) in a
/// protected call with [`msghandler`]. Returns `true`, or the message and
/// `false`. Like `lua.c`'s `pmain` it has two arguments (`argc` and
/// `argv` there), so the chunk runs at the same stack level, and a stack
/// overflow happens at the same depth.
fn pmain(state: &mut State) -> Result<usize, LuaError> {
    let func = state.ci().func;
    let handler = state.heap.alloc(RustFunction::new(msghandler));
    state.push(Value::RustFunction(handler))?;
    state.push(state.arg(2))?;
    match state.pcall_k(func + 4, -1, func + 3, None)? {
        KStatus::Error(_) => {
            state.push(Value::Boolean(false))?;
            Ok(2)
        }
        _ => {
            state.thread.top = func + 1;
            state.push(Value::Boolean(true))?;
            Ok(1)
        }
    }
}

/// `msghandler` of `lua.c`, without `__tostring`: the message (a string
/// or number, else `(error object is a <type> value)`) with a traceback.
fn msghandler(state: &mut State) -> Result<usize, LuaError> {
    let v = state.arg(1);
    let msg = match v {
        Value::String(_) | Value::Integer(_) | Value::Float(_) => {
            let mut buf = Vec::new();
            state.push_tostring(&mut buf, v)?;
            buf
        }
        _ => {
            let mut buf = b"(error object is a ".to_vec();
            buf.extend_from_slice(v.type_name().as_bytes());
            buf.extend_from_slice(b" value)");
            buf
        }
    };
    let tb = state.traceback(Some(&msg), 1)?;
    let s = state.heap.new_string(&tb);
    state.push(Value::String(s))?;
    Ok(1)
}

/// Runs `src` like the standalone interpreter, normally and with GC
/// stress, and checks what it prints and the error it reports.
#[track_caller]
pub(super) fn check_cli(src: &str, output: &str, error: Option<&str>) {
    check_cli_with(src, output, error, |_| {});
}

/// Like [`check_cli`], with `setup` opening further libraries (the string
/// library for the pattern depth tests, #47).
#[track_caller]
pub(super) fn check_cli_with(src: &str, output: &str, error: Option<&str>, setup: fn(&mut State)) {
    for stress in [false, true] {
        assert_eq!(
            run_cli(src, stress, setup),
            Outcome {
                output: output.into(),
                error: error.map(Into::into),
            },
            "for {src:?} (GC stress: {stress})"
        );
    }
}

// ----------------------------------------------------------------------
// Test functions
// ----------------------------------------------------------------------

/// `setmetatable(t, mt)` for tables, without checks.
fn set_metatable(state: &mut State) -> Result<usize, LuaError> {
    let v = state.arg(1);
    let mt = match state.arg(2) {
        Value::Table(t) => Some(t),
        _ => None,
    };
    if let Value::Table(_) = v {
        state.heap.set_metatable(v, mt)?;
    }
    state.push(v)?;
    Ok(1)
}

/// `interrupt(...)`: yields its arguments to [`run_interrupted`], and
/// returns them when resumed.
fn interrupt(state: &mut State) -> Result<usize, LuaError> {
    Err(state.yield_k(state.arg_count(), None))
}

/// `ccall(f, ...)`: calls `f` from Rust without a continuation, so it
/// cannot yield, and returns its results.
fn ccall(state: &mut State) -> Result<usize, LuaError> {
    let func = state.ci().func;
    state.call_k(func + 1, -1, None)?;
    Ok(state.thread.top - (func + 1))
}

// ----------------------------------------------------------------------
// Interruptions
// ----------------------------------------------------------------------

/// Runs `src` in a coroutine, resuming it after every `interrupt` with
/// the values it yielded, like [`INTERRUPT_REFERENCE`].
fn run_interrupted(src: &str, stress: bool) -> Outcome {
    let mut state = new_state(stress);
    let chunk = load(&mut state, src);
    let co = state.new_thread(chunk);
    state.push(Value::Thread(co)).unwrap(); // a root
    let mut narg = 0;
    let error = loop {
        match state.resume(co, narg).unwrap() {
            Some(n) if state.co_status(co).unwrap() == CoStatus::Dead => {
                state.thread.top -= n;
                break None;
            }
            Some(n) => {
                state.output.write(b"--interrupt--\n");
                narg = n;
            }
            None => {
                state.thread.top -= 1;
                let v = state.thread.stack[state.thread.top];
                let e = state.runtime_error(v);
                break Some(String::from_utf8_lossy(&state.error_message(&e)).into_owned());
            }
        }
    };
    state.thread.top -= 1; // the coroutine
    assert_clean(&state, src);
    Outcome {
        output: output(&state),
        error,
    }
}

/// Runs `src` with interruptions, normally and with GC stress, and checks
/// what it prints and the message of its error.
#[track_caller]
pub(super) fn check_interrupt(src: &str, output: &str, error: Option<&str>) {
    for stress in [false, true] {
        assert_eq!(
            run_interrupted(src, stress),
            Outcome {
                output: output.into(),
                error: error.map(Into::into),
            },
            "for {src:?} (GC stress: {stress})"
        );
    }
}

/// Runs `test` on a thread with a 2 MiB stack, which the C-call limit
/// must keep the VM within, also in debug builds.
#[cfg(feature = "std")]
pub(super) fn on_small_stack(test: fn()) {
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(test)
        .unwrap()
        .join()
        .unwrap();
}

#[cfg(not(feature = "std"))]
pub(super) fn on_small_stack(test: fn()) {
    test();
}

/// Errors name the variable the faulty value came from (`varinfo`).
#[test]
fn variable_descriptions() {
    check_cli(
        r#"x.y = 1"#,
        "",
        Some(
            "stdin:1: attempt to index a nil value (global 'x')\nstack traceback:\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = x.y"#,
        "",
        Some(
            "stdin:1: attempt to index a nil value (global 'x')\nstack traceback:\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local x
x.y = 1"#,
        "",
        Some(
            "stdin:2: attempt to index a nil value (local 'x')\nstack traceback:\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local x
local function f() return x.y end
f()"#,
        "",
        Some(
            "stdin:2: attempt to index a nil value (upvalue 'x')\nstack traceback:\n\tstdin:2: in local 'f'\n\tstdin:3: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = {}
t.a.b = 1"#,
        "",
        Some(
            "stdin:2: attempt to index a nil value (field 'a')\nstack traceback:\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = {}
local v = t.a.b"#,
        "",
        Some(
            "stdin:2: attempt to index a nil value (field 'a')\nstack traceback:\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = {}
t[1].x = 1"#,
        "",
        Some(
            "stdin:2: attempt to index a nil value (field 'integer index')\nstack traceback:\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = {}
local k = "key"
local v = t[k].z"#,
        "",
        Some(
            "stdin:3: attempt to index a nil value (field '?')\nstack traceback:\n\tstdin:3: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local x = "3" | 1"#,
        "",
        Some(
            "stdin:1: attempt to perform bitwise operation on a string value (constant '3')\nstack traceback:\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local a = 1.5
local b = a | 1"#,
        "",
        Some(
            "stdin:2: number (local 'a') has no integer representation\nstack traceback:\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = {}
local s = "x" .. t"#,
        "",
        Some(
            "stdin:2: attempt to concatenate a table value (local 't')\nstack traceback:\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = {}
local v = t.n + 1"#,
        "",
        Some(
            "stdin:2: attempt to perform arithmetic on a nil value (field 'n')\nstack traceback:\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = {}
local v = -t.n"#,
        "",
        Some(
            "stdin:2: attempt to perform arithmetic on a nil value (field 'n')\nstack traceback:\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = {}
local v = #t.n"#,
        "",
        Some(
            "stdin:2: attempt to get length of a nil value (field 'n')\nstack traceback:\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = {}
local v = t < 1"#,
        "",
        Some(
            "stdin:2: attempt to compare table with number\nstack traceback:\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local _ENV = nil
local function f() return y end
f()"#,
        "",
        Some(
            "stdin:2: attempt to index a nil value (upvalue '_ENV')\nstack traceback:\n\tstdin:2: in local 'f'\n\tstdin:3: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local function f() local _ENV = {} return y.z end
f()"#,
        "",
        Some(
            "stdin:1: attempt to index a nil value (global 'y')\nstack traceback:\n\tstdin:1: in local 'f'\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = {}
local c = 1
local x = (c and t.a or t.b).c"#,
        "",
        Some(
            "stdin:3: attempt to index a nil value\nstack traceback:\n\tstdin:3: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = setmetatable({}, {__index = function(t, k) return nil end})
local v = t.a.b"#,
        "",
        Some(
            "stdin:2: attempt to index a nil value (field 'a')\nstack traceback:\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local a, b = 1, {}
local c = a + b"#,
        "",
        Some(
            "stdin:2: attempt to perform arithmetic on a table value (local 'b')\nstack traceback:\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local up = {}
local function f() return up.x.y end
f()"#,
        "",
        Some(
            "stdin:2: attempt to index a nil value (field 'x')\nstack traceback:\n\tstdin:2: in local 'f'\n\tstdin:3: in main chunk\n\t[C]: in ?",
        ),
    );
}

/// Call errors name the function from the calling instruction
/// (`funcnamefromcall`), also for metamethods and iterators.
#[test]
fn call_errors() {
    check_cli(
        r#"f()"#,
        "",
        Some(
            "stdin:1: attempt to call a nil value (global 'f')\nstack traceback:\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local f
f()"#,
        "",
        Some(
            "stdin:2: attempt to call a nil value (local 'f')\nstack traceback:\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local f
local function g() f() end
g()"#,
        "",
        Some(
            "stdin:2: attempt to call a nil value (upvalue 'f')\nstack traceback:\n\tstdin:2: in local 'g'\n\tstdin:3: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = {}
t.m()"#,
        "",
        Some(
            "stdin:2: attempt to call a nil value (field 'm')\nstack traceback:\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = {}
t:m()"#,
        "",
        Some(
            "stdin:2: attempt to call a nil value (method 'm')\nstack traceback:\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = {}
t.a.b()"#,
        "",
        Some(
            "stdin:2: attempt to index a nil value (field 'a')\nstack traceback:\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local function g() return undefined() end
g()"#,
        "",
        Some(
            "stdin:1: attempt to call a nil value (global 'undefined')\nstack traceback:\n\tstdin:1: in local 'g'\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"for k in nil do end"#,
        "",
        Some(
            "stdin:1: attempt to call a nil value (for iterator 'for iterator')\nstack traceback:\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = setmetatable({}, {__add = {}})
local x = t + 1"#,
        "",
        Some(
            "stdin:2: attempt to call a table value (metamethod 'add')\nstack traceback:\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = setmetatable({}, {__index = 1})
local x = t.y"#,
        "",
        Some(
            "stdin:2: attempt to index a number value\nstack traceback:\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"print(pcall(nil))"#,
        "false\tattempt to call a nil value\n",
        None,
    );
    check_cli(
        r#"print(pcall(pcall))"#,
        "false\tbad argument #1 to 'pcall' (value expected)\n",
        None,
    );
    check_cli(
        r#"local t = {}
local x = (t.a)(1)"#,
        "",
        Some(
            "stdin:2: attempt to call a nil value (field 'a')\nstack traceback:\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
}

/// `error` adds a position to string messages at its level, any value
/// can be an error object, and `nil` becomes `<no error object>`.
#[test]
fn error_levels_and_values() {
    check_cli(
        r#"error("top")"#,
        "",
        Some(
            "stdin:1: top\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local function f() error("msg") end
f()"#,
        "",
        Some(
            "stdin:1: msg\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in local 'f'\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local function f() error("lvl2", 2) end
local function g()
  f()
end
g()"#,
        "",
        Some(
            "stdin:3: lvl2\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in upvalue 'f'\n\tstdin:3: in local 'g'\n\tstdin:5: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local function f() error("lvl0", 0) end
f()"#,
        "",
        Some(
            "lvl0\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in local 'f'\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local function f() error("lvl3", 3) end
local function g() f() end
local function h()
  g()
end
h()"#,
        "",
        Some(
            "stdin:4: lvl3\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in upvalue 'f'\n\tstdin:2: in upvalue 'g'\n\tstdin:4: in local 'h'\n\tstdin:6: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"error("a", 2)"#,
        "",
        Some(
            "a\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"error("far", 50)"#,
        "",
        Some(
            "far\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"error(42)"#,
        "",
        Some(
            "42\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"error(4.5, 1)"#,
        "",
        Some(
            "4.5\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"error({})"#,
        "",
        Some(
            "(error object is a table value)\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"error(true)"#,
        "",
        Some(
            "(error object is a boolean value)\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(r#"print(pcall(error))"#, "false\t<no error object>\n", None);
    check_cli(
        r#"print(pcall(error, nil))"#,
        "false\t<no error object>\n",
        None,
    );
    check_cli(
        r#"local t = {}
local ok, e = pcall(error, t)
print(ok, e == t)"#,
        "false\ttrue\n",
        None,
    );
    check_cli(r#"print(pcall(error, "x", 0))"#, "false\tx\n", None);
    check_cli(r#"print(pcall(error, "x"))"#, "false\tx\n", None);
    check_cli(
        r#"print(pcall(error, "x", 2))"#,
        "false\tstdin:1: x\n",
        None,
    );
    check_cli(
        r#"local function f() error("in f", 2) end
print(pcall(f))"#,
        "false\tin f\n",
        None,
    );
    check_cli(
        r#"error("x", 1.5)"#,
        "",
        Some(
            "stdin:1: bad argument #2 to 'error' (number has no integer representation)\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"print(pcall(error, "x", "2"))"#,
        "false\tstdin:1: x\n",
        None,
    );
    check_cli(
        r#"error("x", "a")"#,
        "",
        Some(
            "stdin:1: bad argument #2 to 'error' (number expected, got string)\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"error("x", 2.0)"#,
        "",
        Some(
            "x\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"assert(false)"#,
        "",
        Some(
            "stdin:1: assertion failed!\nstack traceback:\n\t[C]: in global 'assert'\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"assert(nil, "custom")"#,
        "",
        Some(
            "stdin:1: custom\nstack traceback:\n\t[C]: in global 'assert'\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = {}
local ok, e = pcall(assert, false, t)
print(ok, e == t)"#,
        "false\ttrue\n",
        None,
    );
}

/// `pcall` and `xpcall` return the results or `false` and the error
/// object; the message handler runs at the error point.
#[test]
fn pcall_and_xpcall() {
    check_cli(
        r#"print(pcall(function(...) return ... end, 1, nil, 3))"#,
        "true\t1\tnil\t3\n",
        None,
    );
    check_cli(r#"print(pcall(function() end))"#, "true\n", None);
    check_cli(r#"print(pcall(print, "inside"))"#, "inside\ntrue\n", None);
    check_cli(
        r#"print(pcall(function() local x = nil; return x.y end))"#,
        "false\tstdin:1: attempt to index a nil value (local 'x')\n",
        None,
    );
    check_cli(
        r#"print(pcall(pcall, error, "e"))"#,
        "true\tfalse\te\n",
        None,
    );
    check_cli(
        r#"print(pcall(function() error({}) end) == false)"#,
        "true\n",
        None,
    );
    check_cli(
        r#"print(xpcall(function(a, b) return a + b end, print, 2, 3))"#,
        "true\t5\n",
        None,
    );
    check_cli(
        r#"print(xpcall(function() error("x") end, function(m) return m .. "!" end))"#,
        "false\tstdin:1: x!\n",
        None,
    );
    check_cli(
        r#"print(xpcall(function() error("x") end, function(m) error("y") end))"#,
        "false\terror in error handling\n",
        None,
    );
    check_cli(
        r#"print(xpcall(function() local x = nil; x() end, function(m) return nil end))"#,
        "false\t<no error object>\n",
        None,
    );
    check_cli(
        r#"print(xpcall(error, error))"#,
        "false\terror in error handling\n",
        None,
    );
    check_cli(
        r#"print(xpcall(error, function(m) return "got " .. m end, "e"))"#,
        "false\tgot e\n",
        None,
    );
    check_cli(
        r#"print(xpcall(function() error(10) end, function(m) return m + 1 end))"#,
        "false\t11\n",
        None,
    );
    check_cli(
        r#"print(xpcall(function()
  return pcall(error, "inner")
end, function(m) return "handler: " .. m end))"#,
        "true\tfalse\tinner\n",
        None,
    );
    check_cli(
        r#"print(xpcall(function()
  local ok, e = pcall(error, "inner")
  error("outer:" .. e)
end, function(m) return "handler: " .. m end))"#,
        "false\thandler: stdin:3: outer:inner\n",
        None,
    );
    check_cli(
        r#"print(xpcall(function()
  return xpcall(error, function(m) return "in " .. m end, "e")
end, function(m) return "out " .. m end))"#,
        "true\tfalse\tin e\n",
        None,
    );
    check_cli(
        r#"print(xpcall(function() error("x") end, function(m)
  return xpcall(error, function(m2) return m .. "+" .. m2 end, "y")
end))"#,
        "false\tfalse\n",
        None,
    );
    check_cli(
        r#"local depth = 0
local function h(m) depth = depth + 1 error(m) end
print(xpcall(error, h, "x"))
print(depth > 100)"#,
        "false\terror in error handling\ntrue\n",
        None,
    );
    check_cli(
        r#"local count = 0
local function h(m) count = count + 1 if count == 1 then error("again") end return m .. "/" .. count end
print(xpcall(error, h, "x"))"#,
        "false\tstdin:2: again/2\n",
        None,
    );
    check_cli(
        r#"pcall()"#,
        "",
        Some(
            "stdin:1: bad argument #1 to 'pcall' (value expected)\nstack traceback:\n\t[C]: in global 'pcall'\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"xpcall(print)"#,
        "",
        Some(
            "stdin:1: bad argument #2 to 'xpcall' (function expected, got no value)\nstack traceback:\n\t[C]: in global 'xpcall'\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"xpcall(print, 1)"#,
        "",
        Some(
            "stdin:1: bad argument #2 to 'xpcall' (function expected, got number)\nstack traceback:\n\t[C]: in global 'xpcall'\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"print(pcall(xpcall))"#,
        "false\tbad argument #2 to 'xpcall' (function expected, got no value)\n",
        None,
    );
}

/// Tracebacks in the `luaL_traceback` format, from errors in the
/// standalone interpreter and from `debug.traceback`.
#[test]
fn tracebacks() {
    check_cli(
        r#"local function lvl3() error("deep") end
local function lvl2() lvl3() end
function glob() lvl2() end
glob()"#,
        "",
        Some(
            "stdin:1: deep\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in upvalue 'lvl3'\n\tstdin:2: in upvalue 'lvl2'\n\tstdin:3: in global 'glob'\n\tstdin:4: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = {}
function t.field() error("f") end
function t:method() self.field() end
t:method()"#,
        "",
        Some(
            "stdin:2: f\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:2: in field 'field'\n\tstdin:3: in method 'method'\n\tstdin:4: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local function f() error("tail") end
local function g() return f() end
g()"#,
        "",
        Some(
            "stdin:1: tail\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in function <stdin:1>\n\t(...tail calls...)\n\tstdin:3: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"for x in function() error("it") end do end"#,
        "",
        Some(
            "stdin:1: it\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in for iterator 'for iterator'\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = setmetatable({}, {__index = function() error("idx") end})
local v = t.x"#,
        "",
        Some(
            "stdin:1: idx\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in metamethod 'index'\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = setmetatable({}, {__add = function(a, b) error("add") end})
local v = t + 1"#,
        "",
        Some(
            "stdin:1: add\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in metamethod 'add'\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = setmetatable({}, {__lt = function(a, b) error("lt") end})
local v = t < t"#,
        "",
        Some(
            "stdin:1: lt\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in metamethod 'lt'\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = setmetatable({}, {__concat = function(a, b) error("cat") end})
local v = "a" .. t"#,
        "",
        Some(
            "stdin:1: cat\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in metamethod 'concat'\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = setmetatable({}, {__newindex = function() error("newidx") end})
t.x = 1"#,
        "",
        Some(
            "stdin:1: newidx\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in metamethod 'newindex'\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local function f() print(debug.traceback()) end
f()"#,
        "stack traceback:\n\tstdin:1: in local 'f'\n\tstdin:2: in main chunk\n\t[C]: in ?\n",
        None,
    );
    check_cli(
        r#"local function f() print(debug.traceback("msg")) end
f()"#,
        "msg\nstack traceback:\n\tstdin:1: in local 'f'\n\tstdin:2: in main chunk\n\t[C]: in ?\n",
        None,
    );
    check_cli(
        r#"local function f() print(debug.traceback("msg", 2)) end
f()"#,
        "msg\nstack traceback:\n\tstdin:2: in main chunk\n\t[C]: in ?\n",
        None,
    );
    check_cli(
        r#"local function f() print(debug.traceback("msg", 0)) end
f()"#,
        "msg\nstack traceback:\n\t[C]: in field 'traceback'\n\tstdin:1: in local 'f'\n\tstdin:2: in main chunk\n\t[C]: in ?\n",
        None,
    );
    check_cli(
        r#"print(debug.traceback("msg", 50))"#,
        "msg\nstack traceback:\n",
        None,
    );
    check_cli(
        r#"print(debug.traceback(42))"#,
        "42\nstack traceback:\n\tstdin:1: in main chunk\n\t[C]: in ?\n",
        None,
    );
    check_cli(
        r#"local t = {}
print(debug.traceback(t) == t)"#,
        "true\n",
        None,
    );
    check_cli(
        r#"pcall(function() print(debug.traceback()) end)"#,
        "stack traceback:\n\tstdin:1: in function <stdin:1>\n\t[C]: in global 'pcall'\n\tstdin:1: in main chunk\n\t[C]: in ?\n",
        None,
    );
    check_cli(
        r#"local function f() print(debug.traceback()) end
pcall(f)"#,
        "stack traceback:\n\tstdin:1: in function <stdin:1>\n\t[C]: in global 'pcall'\n\tstdin:2: in main chunk\n\t[C]: in ?\n",
        None,
    );
    check_cli(
        r#"print(xpcall(function() local x = nil; x.y = 1 end, debug.traceback))"#,
        "false\tstdin:1: attempt to index a nil value (local 'x')\nstack traceback:\n\tstdin:1: in function <stdin:1>\n\t[C]: in global 'xpcall'\n\tstdin:1: in main chunk\n\t[C]: in ?\n",
        None,
    );
    check_cli(
        r#"local function rec(n) if n == 0 then print(debug.traceback("long")) else rec(n - 1) end end
rec(30)"#,
        "long\nstack traceback:\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\t...\t(skipping 11 levels)\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in local 'rec'\n\tstdin:2: in main chunk\n\t[C]: in ?\n",
        None,
    );
    check_cli(
        r#"local function rec(n) if n == 0 then print(debug.traceback("exact")) else rec(n - 1) end end
rec(19)"#,
        "exact\nstack traceback:\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in local 'rec'\n\tstdin:2: in main chunk\n\t[C]: in ?\n",
        None,
    );
    check_cli(
        r#"local function rec(n) if n == 0 then print(debug.traceback("over")) else rec(n - 1) end end
rec(20)"#,
        "over\nstack traceback:\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\t...\t(skipping 1 levels)\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in local 'rec'\n\tstdin:2: in main chunk\n\t[C]: in ?\n",
        None,
    );
    check_cli(
        r#"local function rec(n) if n == 0 then error("deep") else return 1 + rec(n - 1) end end
rec(40)"#,
        "",
        Some(
            "stdin:1: deep\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\t...\t(skipping 22 levels)\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in upvalue 'rec'\n\tstdin:1: in local 'rec'\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"error(nil)"#,
        "",
        Some(
            "(error object is a nil value)\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
    check_cli(
        r#"local t = {}
t.x.y = 1"#,
        "",
        Some(
            "stdin:2: attempt to index a nil value (field 'x')\nstack traceback:\n\tstdin:2: in main chunk\n\t[C]: in ?",
        ),
    );
}

/// Deep Lua recursion is a catchable `stack overflow`; nested calls
/// through Rust (`pcall`, metamethods, handlers) end in `C stack
/// overflow` or `error in error handling`. Neither overflows the Rust
/// stack.
#[test]
fn stack_overflows() {
    on_small_stack(|| {
        check_cli(
            r#"local function f() return 1 + f() end
    print(pcall(f))
    print(pcall(f))
    print("still alive")"#,
            "false\tstdin:1: stack overflow\nfalse\tstdin:1: stack overflow\nstill alive\n",
            None,
        );
        check_cli(
            r#"local function f() return 1 + f() end
    print(xpcall(f, function(m) return "h:" .. m end))"#,
            "false\th:stdin:1: stack overflow\n",
            None,
        );
        check_cli(
            r#"local function f() return 1 + f() end
    local function h(m) return h(m) .. "x" end
    print(xpcall(f, h))"#,
            "false\terror in error handling\n",
            None,
        );
        check_cli(
            r#"local depth = 0
    local function f()
      depth = depth + 1
      local ok, e = pcall(f)
      if not ok then print(depth, e) end
      return true
    end
    f()"#,
            "198\tC stack overflow\n",
            None,
        );
        check_cli(
            r#"local t = setmetatable({}, {__index = function(t, k) return t[k] end})
    print(pcall(function() return t.x end))"#,
            "false\tstdin:1: C stack overflow\n",
            None,
        );
        check_cli(
            r#"local depth = 0
    local t
    t = setmetatable({}, {__add = function(a, b) depth = depth + 1 return t + 1 end})
    print(pcall(function() return t + 1 end))
    print(depth)"#,
            "false\tstdin:3: C stack overflow\n196\n",
            None,
        );
        check_cli(
            r#"local function f() return 1 + f() end
    f()"#,
            "",
            Some(
                "stdin:1: stack overflow\nstack traceback:\n\tstdin:1: in upvalue 'f'\n\tstdin:1: in upvalue 'f'\n\tstdin:1: in upvalue 'f'\n\tstdin:1: in upvalue 'f'\n\tstdin:1: in upvalue 'f'\n\tstdin:1: in upvalue 'f'\n\tstdin:1: in upvalue 'f'\n\tstdin:1: in upvalue 'f'\n\tstdin:1: in upvalue 'f'\n\tstdin:1: in upvalue 'f'\n\t...\t(skipping 999970 levels)\n\tstdin:1: in upvalue 'f'\n\tstdin:1: in upvalue 'f'\n\tstdin:1: in upvalue 'f'\n\tstdin:1: in upvalue 'f'\n\tstdin:1: in upvalue 'f'\n\tstdin:1: in upvalue 'f'\n\tstdin:1: in upvalue 'f'\n\tstdin:1: in upvalue 'f'\n\tstdin:1: in local 'f'\n\tstdin:2: in main chunk\n\t[C]: in ?",
            ),
        );
        check_cli(
            r#"local function it() for _ in it do end end
    print(pcall(it))"#,
            "false\tstdin:1: C stack overflow\n",
            None,
        );
        check_cli(
            r#"local function f() return xpcall(f, function(m) return m end) end
    local r = {f()}
    print(#r, r[#r])"#,
            "199\tC stack overflow\n",
            None,
        );
    });
}

/// An interruption unwinds the Rust stack and the frames are resumed
/// from their saved state, in Lua calls and `for` iterators.
#[test]
fn interrupts_resume_lua_frames() {
    check_interrupt(
        r#"print(1)
print(interrupt(2, 3))
print(4)"#,
        "1\n--interrupt--\n2\t3\n4\n",
        None,
    );
    check_interrupt(
        r#"local function f(x) return interrupt(x) + 1 end
print(f(1), f(10))"#,
        "--interrupt--\n--interrupt--\n2\t11\n",
        None,
    );
    check_interrupt(
        r#"local function f(n) if n == 0 then return interrupt("bottom") end return f(n - 1) end
print(f(5))"#,
        "--interrupt--\nbottom\n",
        None,
    );
    check_interrupt(
        r#"local function f() return interrupt("tail") end
print(f())"#,
        "--interrupt--\ntail\n",
        None,
    );
    check_interrupt(
        r#"for i in function(_, i) interrupt(i) if i < 3 then return i + 1 end end, nil, 0 do print("i", i) end"#,
        "--interrupt--\ni\t1\n--interrupt--\ni\t2\n--interrupt--\ni\t3\n--interrupt--\n",
        None,
    );
    check_interrupt(
        r#"local t = {}
for i = 1, 3 do t[i] = interrupt(i * 10) end
print(t[1], t[2], t[3])"#,
        "--interrupt--\n--interrupt--\n--interrupt--\n10\t20\t30\n",
        None,
    );
    check_interrupt(
        r#"local x = 0
local function inc() x = x + 1 return x end
local a, b, c = interrupt(inc(), inc(), inc())
print(a, b, c, x)"#,
        "--interrupt--\n1\t2\t3\t3\n",
        None,
    );
    check_interrupt(
        r#"interrupt()
error("boom")"#,
        "--interrupt--\n",
        Some("stdin:2: boom"),
    );
}

/// `pcall` and `xpcall` continue after an interruption through their
/// continuation, and recover from errors raised after it.
#[test]
fn interrupts_in_protected_calls() {
    check_interrupt(
        r#"print(pcall(function(a) local r = interrupt(a) return r * 2 end, 21))"#,
        "--interrupt--\ntrue\t42\n",
        None,
    );
    check_interrupt(
        r#"print(pcall(function() interrupt() error("after") end))"#,
        "--interrupt--\nfalse\tstdin:1: after\n",
        None,
    );
    check_interrupt(
        r#"print(pcall(function() interrupt() error({}) end) == false)"#,
        "--interrupt--\ntrue\n",
        None,
    );
    check_interrupt(
        r#"print(xpcall(function() interrupt() error("e") end, function(m) return "h:" .. m end))"#,
        "--interrupt--\nfalse\th:stdin:1: e\n",
        None,
    );
    check_interrupt(
        r#"print(xpcall(function() interrupt("x") return "done" end, print))"#,
        "--interrupt--\ntrue\tdone\n",
        None,
    );
    check_interrupt(
        r#"print(pcall(function()
  local ok, e = pcall(function() interrupt(1) error("inner") end)
  print("inner:", ok, e)
  interrupt(2)
  error("outer")
end))"#,
        "--interrupt--\ninner:\tfalse\tstdin:2: inner\n--interrupt--\nfalse\tstdin:5: outer\n",
        None,
    );
    check_interrupt(
        r#"print(pcall(pcall, function() interrupt() error("nested") end))"#,
        "--interrupt--\ntrue\tfalse\tstdin:1: nested\n",
        None,
    );
    check_interrupt(
        r#"print(pcall(function() interrupt() local x = nil; return x.field end))"#,
        "--interrupt--\nfalse\tstdin:1: attempt to index a nil value (local 'x')\n",
        None,
    );
    check_interrupt(
        r#"local function f() return 1 + f() end
print(pcall(function() interrupt() return f() end))
print("alive")"#,
        "--interrupt--\nfalse\tstdin:1: stack overflow\nalive\n",
        None,
    );
    check_interrupt(
        r#"print(pcall(function() return pcall(function() interrupt() return 1 end) end))"#,
        "--interrupt--\ntrue\ttrue\t1\n",
        None,
    );
    check_interrupt(
        r#"print(xpcall(function() interrupt() error("e1") end, function(m)
  return m .. "!"
end))"#,
        "--interrupt--\nfalse\tstdin:1: e1!\n",
        None,
    );
    check_interrupt(
        r#"local function f() interrupt() error("unprotected") end
print(pcall(f))
f()"#,
        "--interrupt--\nfalse\tstdin:1: unprotected\n--interrupt--\n",
        Some("stdin:1: unprotected"),
    );
}

/// An interruption in a metamethod is finished by `finish_op` after the
/// resume: results go to their register, comparisons decide the jump,
/// and concatenations go on.
#[test]
fn interrupts_in_metamethods() {
    check_interrupt(
        r#"local t = setmetatable({}, {__index = function(t, k) return interrupt(k .. "!") end})
print(t.foo, t[1])"#,
        "--interrupt--\n--interrupt--\nfoo!\t1!\n",
        None,
    );
    check_interrupt(
        r#"local t = setmetatable({}, {__index = function(t, k) return interrupt(k) end})
local o = {}
setmetatable(o, {__index = function(_, k) return function(self, x) return interrupt(x) end end})
print(o:method(5))"#,
        "--interrupt--\n5\n",
        None,
    );
    check_interrupt(
        r#"local mt = {__add = function(a, b) return interrupt("add") end, __unm = function(a) return interrupt("unm") end, __len = function(a) return interrupt(7) end}
local t = setmetatable({}, mt)
print(t + 1, 2 + t, -t, #t)"#,
        "--interrupt--\n--interrupt--\n--interrupt--\n--interrupt--\nadd\tadd\tunm\t7\n",
        None,
    );
    check_interrupt(
        r#"local mt = {__band = function(a, b) return interrupt(3) end, __shl = function(a, b) return interrupt(4) end, __bnot = function(a) return interrupt(5) end}
local t = setmetatable({}, mt)
print(t & 1, 1 << t, ~t)"#,
        "--interrupt--\n--interrupt--\n--interrupt--\n3\t4\t5\n",
        None,
    );
    check_interrupt(
        r#"local mt = {__lt = function(a, b) return interrupt(true) end, __le = function(a, b) return interrupt(false) end}
local a, b = setmetatable({}, mt), setmetatable({}, mt)
if a < b then print("lt") end
if a <= b then print("le") else print("not le") end
if a > 1 then print("gt") end
if 1 >= a then print("ge") else print("not ge") end"#,
        "--interrupt--\nlt\n--interrupt--\nnot le\n--interrupt--\ngt\n--interrupt--\nnot ge\n",
        None,
    );
    check_interrupt(
        r#"local mt = {__eq = function(a, b) return interrupt(1) end}
local a, b = setmetatable({}, mt), setmetatable({}, mt)
print(a == b, a ~= b)"#,
        "--interrupt--\n--interrupt--\ntrue\tfalse\n",
        None,
    );
    check_interrupt(
        r#"local mt = {__concat = function(a, b) return interrupt("[]") end}
local t = setmetatable({}, mt)
print("a" .. t .. "b" .. "c", t .. "x")"#,
        "--interrupt--\n--interrupt--\na[]\t[]\n",
        None,
    );
    check_interrupt(
        r#"local store = {}
local t = setmetatable({}, {__newindex = function(t, k, v) interrupt(k) store[k] = v end})
t.a = 1
print(store.a, t.a)"#,
        "--interrupt--\n1\tnil\n",
        None,
    );
    check_interrupt(
        r#"local t = setmetatable({}, {__call = function(self, a) return interrupt(a + 1) end})
print(t(1))"#,
        "--interrupt--\n2\n",
        None,
    );
}

/// A Rust function without a continuation, and a message handler, are
/// C-call boundaries: interrupting across them is an error.
#[test]
fn interrupts_and_c_call_boundaries() {
    check_interrupt(
        r#"print(pcall(ccall, interrupt))"#,
        "false\tattempt to yield across a C-call boundary\n",
        None,
    );
    check_interrupt(
        r#"print(pcall(ccall, function() return interrupt(1) end))"#,
        "false\tattempt to yield across a C-call boundary\n",
        None,
    );
    check_interrupt(
        r#"print(ccall(function(a) return a * 2 end, 21))"#,
        "42\n",
        None,
    );
    check_interrupt(
        r#"print(xpcall(error, function(m) interrupt() return m end, "x"))"#,
        "false\terror in error handling\n",
        None,
    );
    check_interrupt(
        r#"print(pcall(ccall, pcall, function() return interrupt(1) end))"#,
        "true\tfalse\tattempt to yield across a C-call boundary\n",
        None,
    );
    check_interrupt(
        r#"ccall(interrupt)"#,
        "",
        Some("attempt to yield across a C-call boundary"),
    );
}

/// A traceback names an unnamed function through the registry's `_LOADED`
/// table, also when that table holds a non-string key or is not a table at
/// all (`pushglobalfuncname` / `findfield`).
#[test]
fn tracebacks_read_the_loaded_table() {
    check_cli(
        r#"local reg = debug.getregistry()
local f = function () return debug.traceback("m", 1) end
reg._LOADED = {[1] = true, fn = f}
print(pcall(f))
reg._LOADED = 5
print(pcall(f))"#,
        "true\tm\nstack traceback:\n\tstdin:2: in function 'fn'\n\t[C]: in global 'pcall'\n\tstdin:4: in main chunk\n\t[C]: in ?\ntrue\tm\nstack traceback:\n\tstdin:2: in function <stdin:2>\n\t[C]: in global 'pcall'\n\tstdin:6: in main chunk\n\t[C]: in ?\n",
        None,
    );
}

/// Ordinary errors caught by `pcall_raw` retain an existing 264-slot register
/// window instead of shrinking it back to the basic stack size (#144).
#[test]
fn pcall_raw_retains_fast_window_on_ordinary_error() {
    let mut state = new_state(false);
    // Warm up the main thread so it allocates the 264-slot register window.
    let warmup = load(&mut state, "local x = 1 + 2; return x");
    let res = state.call_function(warmup, &[]).unwrap();
    assert!(matches!(res.as_slice(), [Value::Integer(3)]));
    assert_eq!(state.thread.stack.len(), 264);

    // Raise an ordinary error caught by `pcall_raw` inside `call_function`.
    let fail = load(&mut state, "error('boom')");
    let err = state.call_function(fail, &[]).unwrap_err();
    assert_eq!(err.status, crate::vm::Status::Runtime);
    assert_eq!(
        state.thread.stack.len(),
        264,
        "pcall_raw shrank the register window on an ordinary error"
    );
    assert_eq!(
        state.heap.total_bytes(),
        state.heap.recount_bytes() + crate::heap::HeapObject::extra_bytes(&state.thread),
    );
}

/// Ordinary errors raised after a yield inside `pcall` inside a coroutine
/// (`finish_pcall_k`) retain the coroutine's existing 264-slot register window
/// (#144).
#[test]
fn finish_pcall_k_retains_fast_window_after_yield_and_error() {
    let mut state = new_state(false);
    let src = r#"
co = coroutine.create(function()
    -- Yield once from the top-level Lua frame so the fast resume path
    -- allocates the 264-slot register window on this coroutine.
    coroutine.yield("warm")
    local ok, err = pcall(function()
        coroutine.yield("in-pcall")
        error("boom")
    end)
    -- Yield while still suspended so the test can inspect `co`'s stack
    -- before coroutine teardown.
    coroutine.yield("after-pcall", ok, err)
end)
local ok1, tag1 = coroutine.resume(co)
assert(ok1 and tag1 == "warm")
local ok2, tag2 = coroutine.resume(co)
assert(ok2 and tag2 == "in-pcall")
local ok3, tag3, pok, perr = coroutine.resume(co)
assert(ok3 and tag3 == "after-pcall" and pok == false)
assert(string.find(perr, "boom", 1, true))
return co
"#;
    state.open_string();
    let chunk = load(&mut state, src);
    let res = state.call_function(chunk, &[]).unwrap();
    let Value::Thread(co_ref) = res[0] else {
        panic!("expected returned `co` to be a thread, got {:?}", res[0]);
    };
    let co_len = state.heap.get(co_ref).unwrap().stack.len();
    assert_eq!(
        co_len, 264,
        "finish_pcall_k shrank the coroutine's register window on an ordinary error"
    );
}

/// Deeply grown stacks still release excess capacity on error recovery,
/// small `max_lua_stack` limits are respected (including after stack overflow
/// and GC), and stacks smaller than the window are never enlarged (#144).
#[test]
fn pcall_shrinks_deep_stack_and_respects_max_lua_stack() {
    // 1. Deep recursion caught by `pcall_raw` shrinks back to the slots in
    //    use plus the next frame's 256-slot window (#159) and releases excess
    //    Vec capacity.
    let mut state = new_state(false);
    let deep = load(
        &mut state,
        r#"
local function rec(n)
    local a, b, c, d = n, n + 1, n + 2, n + 3
    if n == 0 then error("deep") end
    return a + b + c + d + rec(n - 1)
end
rec(250)
"#,
    );
    let err = state.call_function(deep, &[]).unwrap_err();
    assert_eq!(err.status, crate::vm::Status::Runtime);
    // The 21 slots in use (the base frame's `LUA_MINSTACK`) and a 256-slot
    // window above them, plus `EXTRA_STACK`.
    assert_eq!(state.thread.live_len(), 21);
    assert_eq!(state.thread.stack.len(), 21 + 256 + 5);
    assert!(
        state.thread.stack.capacity() <= 2 * 264,
        "excess stack capacity was not released: {}",
        state.thread.stack.capacity()
    );

    // 2. Small `max_lua_stack` limits: stack overflow + recovery + GC must
    //    always leave `stack_size() <= max_lua_stack` and allow another
    //    clean `stack overflow` (never `error in error handling`).
    for limit in [40usize, 100, 258, 259, 260] {
        let mut s = new_state(false);
        s.max_lua_stack = limit;
        let overflow = load(&mut s, "local function f() return 1 + f() end; return f()");
        let err1 = s.call_function(overflow, &[]).unwrap_err();
        let msg1 = String::from_utf8_lossy(&s.error_message(&err1)).into_owned();
        assert!(msg1.ends_with("stack overflow"), "limit={limit}: {msg1}");
        assert!(
            s.thread.stack_size() <= limit,
            "limit={limit}: stack_size {} exceeded max_lua_stack",
            s.thread.stack_size()
        );
        if limit >= 259 {
            assert!(
                s.thread.stack.len() >= 264,
                "limit={limit}: expected the 264-slot window to be retained, got {}",
                s.thread.stack.len()
            );
        }
        // GC must also respect `max_lua_stack`.
        s.collect_garbage();
        assert!(
            s.thread.stack_size() <= limit,
            "limit={limit}: stack_size {} exceeded max_lua_stack after GC",
            s.thread.stack_size()
        );
        // Second overflow must still be `stack overflow`, not `error in error handling`.
        let overflow2 = load(&mut s, "local function f() return 1 + f() end; return f()");
        let err2 = s.call_function(overflow2, &[]).unwrap_err();
        let msg2 = String::from_utf8_lossy(&s.error_message(&err2)).into_owned();
        assert!(msg2.ends_with("stack overflow"), "limit={limit}: {msg2}");
    }

    // 3. A stack smaller than the window is never enlarged by shrinking.
    let mut small = new_state(false);
    let initial_len = small.thread.stack.len();
    assert!(initial_len < 264);
    let fail_res: Result<(), _> = small.pcall_raw(1, 0, |s| Err(s.runerror("small")));
    assert!(fail_res.is_err());
    assert_eq!(small.thread.stack.len(), initial_len);
}
