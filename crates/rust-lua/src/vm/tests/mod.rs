//! VM tests. Each task of #7 and the libraries have their own file; this
//! file holds the differential harness.
//!
//! A test runs a Lua snippet with `print` and the test-only `assert`, and
//! compares what it prints, and the message of the error it ends with, if
//! any, with the reference interpreter. Every snippet runs in every
//! [`GcMode`]: normally, and with the collector running at every safe point
//! (full collections find missing roots as stale-handle errors; minor
//! collections and incremental steps find missing write barriers).
//!
//! Like the standalone interpreter (`lua.c`), the state switches to
//! generational mode before the snippet runs, except in
//! [`GcMode::IncStepStress`], which keeps the library's incremental default.
//!
//! # Expected results
//!
//! The expected strings are the output of Lua 5.5.1 for the same snippet
//! read from standard input, which names the chunk `=stdin` like the
//! harness does:
//!
//! ```sh
//! printf '%s' "$SRC" | lua5.5 - 2>err.txt
//! ```
//!
//! The standard output is the expected output. For a snippet that fails,
//! the expected message is the first line of `err.txt` without the
//! `lua5.5: ` prefix (`lua.c` puts it there and adds a traceback). The
//! snippets use no other library functions, and `assert` behaves like the
//! reference's.

mod baselib;
mod close;
mod conformance;
mod coroutine;
mod coroutine_frames;
mod dblib;
mod depth;
mod errors;
mod fast_fns;
mod foundation;
mod gc_finalize;
mod gc_generational;
mod gc_incremental;
mod gc_weak;
mod hotloop;
mod hotloop_arith;
mod hotloop_array;
#[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
mod hotloop_fuzz;
mod hotloop_generic;
mod hotloop_nested;
mod hotloop_while;
#[cfg(feature = "std")]
mod io_process;
#[cfg(feature = "std")]
mod iolib;
mod loadlib;
mod mathlib;
mod memory_limit;
mod meta;
mod metamethod_frames;
mod ops;
#[cfg(feature = "std")]
mod oslib;
mod pcall_frames;
mod perf_regressions;
mod rust_calls;
#[cfg(feature = "std")]
mod stdio_callback;
mod strlib;
mod strlib_dump;
mod strlib_format;
mod strlib_pack;
mod strlib_pattern;
mod tablib;
mod userdata;
mod utf8lib;

use alloc::string::String;
use alloc::vec::Vec;

use super::{Output, State};
use crate::compile::compile;
use crate::lex::Lexer;
use crate::parse::parse;
use crate::value::Value;

/// The chunk name of the tests, the one `lua5.5 -` gives standard input.
const CHUNK: &[u8] = b"=stdin";

/// What running a snippet printed, and the message of its error, if any.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Outcome {
    pub(super) output: String,
    pub(super) error: Option<String>,
}

/// How the collector runs during a snippet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GcMode {
    /// Generational mode; the collector paces itself, as in `lua5.5`.
    Normal,
    /// Generational mode with a full collection at every safe point (finds
    /// missing roots).
    Stress,
    /// Generational mode with a minor collection at every safe point
    /// (finds missing generational barriers).
    StepStress,
    /// Incremental mode with one bounded step at every safe point (finds
    /// missing incremental barriers).
    IncStepStress,
}

impl GcMode {
    /// Sets up `state` for this mode: the stress flags, and generational
    /// mode as `lua.c` starts it (`lua_gc(L, LUA_GCGEN)`).
    pub(super) fn apply(self, state: &mut State) {
        state.gc_stress = self == GcMode::Stress;
        state.gc_step_stress = matches!(self, GcMode::StepStress | GcMode::IncStepStress);
        if self != GcMode::IncStepStress {
            state.change_gc_mode(true);
        }
    }
}

/// The modes every snippet runs in.
pub(super) const MODES: [GcMode; 4] = [
    GcMode::Normal,
    GcMode::Stress,
    GcMode::StepStress,
    GcMode::IncStepStress,
];

/// Compiles and runs `src` in a new state, with the collector running at
/// every safe point if `stress`.
#[track_caller]
pub(super) fn run(src: &str, stress: bool) -> Outcome {
    run_with_setup(src, stress, |_| {})
}

/// Runs with test-only functions/objects installed before loading the chunk.
pub(super) fn run_with_setup(src: &str, stress: bool, setup: fn(&mut State)) -> Outcome {
    let mode = if stress {
        GcMode::Stress
    } else {
        GcMode::Normal
    };
    run_mode(src, mode, setup)
}

/// Runs `src` with the collector in `mode`.
pub(super) fn run_mode(src: &str, mode: GcMode, setup: fn(&mut State)) -> Outcome {
    let block = match parse(Lexer::new(src.as_bytes(), CHUNK)) {
        Ok(block) => block,
        Err(err) => panic!("parse error for {src:?}: {err}"),
    };
    let proto = match compile(&block, CHUNK) {
        Ok(proto) => proto,
        Err(err) => panic!("compile error for {src:?}: {err}"),
    };
    let mut state = State {
        output: Output::Buffer(Vec::new()),
        ..State::default()
    };
    mode.apply(&mut state);
    setup(&mut state);
    let f = state.load(proto);
    let result = state.call_function(Value::LuaFunction(f), &[]);
    let error = result
        .err()
        .map(|e| String::from_utf8_lossy(&state.error_message(&e)).into_owned());
    // Whatever happened, the state is back at its base frame.
    assert_eq!(state.thread.frames.len(), 1, "frames left for {src:?}");
    assert_eq!(state.thread.top, 1, "values left for {src:?}");
    assert!(
        state.thread.open_upvals.is_empty(),
        "open upvalues left for {src:?}"
    );
    assert_eq!(state.thread.n_ccalls, 0, "C calls left for {src:?}");
    // The byte estimate is exact: it matches a recount of every object plus
    // the running thread's buffers.
    state.heap.sync_running_thread(&state.thread);
    assert_eq!(
        state.heap.total_bytes(),
        state.heap.recount_bytes() + crate::heap::HeapObject::extra_bytes(&state.thread),
        "byte accounting drifted for {src:?} ({mode:?})"
    );
    let Output::Buffer(buf) = &state.output else {
        unreachable!("the output was set to a buffer")
    };
    Outcome {
        output: String::from_utf8_lossy(buf).into_owned(),
        error,
    }
}

/// Runs `src` in every collector mode and checks that it succeeds with
/// `output`.
#[track_caller]
pub(super) fn check(src: &str, output: &str) {
    for mode in MODES {
        let outcome = run_mode(src, mode, |_| {});
        assert_eq!(
            outcome,
            Outcome {
                output: output.into(),
                error: None,
            },
            "for {src:?} ({mode:?})"
        );
    }
}

/// Runs `src` in every collector mode and checks that it prints `output`
/// and then fails with `error`.
#[track_caller]
pub(super) fn check_err(src: &str, output: &str, error: &str) {
    for mode in MODES {
        let outcome = run_mode(src, mode, |_| {});
        assert_eq!(
            outcome,
            Outcome {
                output: output.into(),
                error: Some(error.into()),
            },
            "for {src:?} ({mode:?})"
        );
    }
}

/// Like [`check`] and [`check_err`], with `setup` run on the state before
/// the chunk loads (test-only functions), in every collector mode: `src`
/// prints `output` and then fails with `error`, if one is given.
#[track_caller]
pub(super) fn check_with_setup(
    src: &str,
    setup: fn(&mut State),
    output: &str,
    error: Option<&str>,
) {
    for mode in MODES {
        let outcome = run_mode(src, mode, setup);
        assert_eq!(
            outcome,
            Outcome {
                output: output.into(),
                error: error.map(Into::into),
            },
            "for {src:?} ({mode:?})"
        );
    }
}

/// Like [`check`], with the string library open (#46).
#[track_caller]
pub(super) fn check_strlib(src: &str, output: &str) {
    for mode in MODES {
        let outcome = run_mode(src, mode, |state| state.open_string());
        assert_eq!(
            outcome,
            Outcome {
                output: output.into(),
                error: None,
            },
            "for {src:?} ({mode:?})"
        );
    }
}

/// Like [`check_err`], with the string library open (#46).
#[track_caller]
pub(super) fn check_strlib_err(src: &str, output: &str, error: &str) {
    for mode in MODES {
        let outcome = run_mode(src, mode, |state| state.open_string());
        assert_eq!(
            outcome,
            Outcome {
                output: output.into(),
                error: Some(error.into()),
            },
            "for {src:?} ({mode:?})"
        );
    }
}

/// Opens the libraries of #12 and the `string` and `debug` libraries,
/// which the official tests use.
pub(super) fn open_libs(state: &mut State) {
    state.open_string();
    state.open_table();
    state.open_math();
    state.open_utf8();
    state.open_debug();
}

/// Like [`check`], with the `string`, `table`, `math`, `utf8` and `debug`
/// libraries open (#12).
#[track_caller]
pub(super) fn check_libs(src: &str, output: &str) {
    check_with_setup(src, open_libs, output, None);
}

/// Like [`check_err`], with the `string`, `table`, `math`, `utf8` and
/// `debug` libraries open (#12).
#[track_caller]
pub(super) fn check_libs_err(src: &str, output: &str, error: &str) {
    check_with_setup(src, open_libs, output, Some(error));
}

/// Like [`check_libs`], in the collector modes `modes` only: for long
/// official test files whose loops call library functions so often that a
/// collection at every safe point takes minutes in a debug build.
#[track_caller]
pub(super) fn check_libs_in(src: &str, modes: &[GcMode], output: &str) {
    for &mode in modes {
        let outcome = run_mode(src, mode, open_libs);
        assert_eq!(
            outcome,
            Outcome {
                output: output.into(),
                error: None,
            },
            "for {src:?} ({mode:?})"
        );
    }
}

/// Loads `src` into `state` without running it.
fn load(state: &mut State, src: &str) -> crate::heap::Gc<crate::value::LuaFunction> {
    let block = parse(Lexer::new(src.as_bytes(), CHUNK)).expect("valid syntax");
    state.load(compile(&block, CHUNK).expect("compiles"))
}

/// A state whose `print` writes to a buffer.
fn buffered_state() -> State {
    State {
        output: Output::Buffer(Vec::new()),
        ..State::default()
    }
}

#[test]
fn state_is_usable_after_an_error() {
    let mut state = buffered_state();
    let f = load(
        &mut state,
        "local t = {} local function g() t.x.y = 1 end g()",
    );
    let err = state.call_function(Value::LuaFunction(f), &[]).unwrap_err();
    assert_eq!(
        state.error_message(&err),
        b"stdin:1: attempt to index a nil value (field 'x')"
    );
    assert_eq!(state.thread.frames.len(), 1);
    let f = load(&mut state, "print('again')");
    state.call_function(Value::LuaFunction(f), &[]).unwrap();
    let Output::Buffer(buf) = &state.output else {
        unreachable!()
    };
    assert_eq!(buf, b"again\n");
}

#[test]
fn arguments_and_results_cross_the_entry_point() {
    let mut state = buffered_state();
    let f = load(&mut state, "local a, b = ... return b, a, a + b");
    let results = state
        .call_function(
            Value::LuaFunction(f),
            &[Value::Integer(2), Value::Float(0.5)],
        )
        .unwrap();
    assert!(matches!(
        results[..],
        [Value::Float(0.5), Value::Integer(2), Value::Float(2.5)]
    ));
}

#[test]
fn the_stack_shrinks_back_after_a_stack_overflow() {
    let mut state = buffered_state();
    let f = load(&mut state, "local function f() return 1 + f() end f()");
    state.call_function(Value::LuaFunction(f), &[]).unwrap_err();
    // The slots in use and the next frame's register window (#159).
    assert!(state.thread.stack_size() <= state.thread.live_len() + 256);
    // The overflow can happen again: the stack is not stuck at the size
    // for handling the error.
    let f = load(&mut state, "local function f() return 1 + f() end f()");
    let err = state.call_function(Value::LuaFunction(f), &[]).unwrap_err();
    assert_eq!(state.error_message(&err), b"stdin:1: stack overflow");
}

#[test]
fn a_stale_handle_is_a_lua_error_not_a_panic() {
    let mut state = buffered_state();
    let f = load(&mut state, "return 1");
    // Nothing roots the closure: the collector frees it.
    state.collect_garbage();
    let err = state.call_function(Value::LuaFunction(f), &[]).unwrap_err();
    assert_eq!(err.status, super::Status::Internal);
    assert_eq!(state.error_message(&err), super::STALE_MESSAGE.as_bytes());
}

#[test]
fn rust_roots_keep_values_alive() {
    let mut state = buffered_state();
    let f = load(&mut state, "return 1");
    state.rust_roots.add(Value::LuaFunction(f));
    state.collect_garbage();
    let results = state.call_function(Value::LuaFunction(f), &[]).unwrap();
    assert!(matches!(results[..], [Value::Integer(1)]));
}

#[test]
fn error_objects_of_any_type() {
    let mut state = buffered_state();
    for (src, msg) in [
        ("assert(false, 42)", &b"42"[..]),
        ("assert(false, 1.5)", b"1.5"),
        ("assert(false, {})", b"(error object is a table value)"),
        ("assert(false, true)", b"(error object is a boolean value)"),
    ] {
        let f = load(&mut state, src);
        let err = state.call_function(Value::LuaFunction(f), &[]).unwrap_err();
        assert_eq!(state.error_message(&err), msg, "{src}");
    }
}
