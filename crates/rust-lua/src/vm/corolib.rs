//! The coroutine library (`lcorolib.c`, manual §6.2): `coroutine.create`,
//! `resume`, `yield`, `status`, `wrap`, `isyieldable`, `running` and
//! `close`, on the thread machinery of `coroutine.rs`.

use super::builtins::is_function;
use super::coroutine::CoStatus;
use super::stack::{BASIC_STACK_SIZE, EXTRA_STACK};
use super::{LuaError, State, Status};
use crate::heap::Gc;
use crate::table::Table;
use crate::value::{RustFn, RustFunction, Thread, ThreadStatus, Value};

/// The functions of the library (`co_funcs`).
const FUNCS: [(&str, RustFn); 8] = [
    ("create", create),
    ("resume", resume),
    ("running", running),
    ("status", status),
    ("wrap", wrap),
    ("yield", yield_),
    ("isyieldable", isyieldable),
    ("close", close),
];

/// Sets the global `coroutine` to the library table (`luaopen_coroutine`).
pub(super) fn open(state: &mut State) {
    // Nothing here is a safe point, so the new objects need no roots.
    let lib = state.heap.alloc(Table::with_capacity(0, FUNCS.len()));
    for (name, func) in FUNCS {
        let f = state.heap.alloc(RustFunction::new(func));
        let fast = match name {
            "create" => crate::value::FastFn::CoCreate,
            "resume" => crate::value::FastFn::CoResume,
            "wrap" => crate::value::FastFn::CoWrap,
            // The threaded interpreter raises the yield itself (#161).
            "yield" => crate::value::FastFn::Yield,
            _ => crate::value::FastFn::None,
        };
        if fast != crate::value::FastFn::None {
            state.mark_fast(Value::RustFunction(f), fast);
        }
        let key = Value::String(state.heap.new_string(name.as_bytes()));
        // A string key and a live table: this cannot fail.
        let _ = state.heap.table_set(lib, key, Value::RustFunction(f));
    }
    let key = Value::String(state.heap.new_string(b"coroutine"));
    let _ = state.heap.table_set(state.globals, key, Value::Table(lib));
    // `luaL_requiref`: the library is also in `package.loaded`.
    let _ = state.set_loaded("coroutine", Value::Table(lib));
}

/// Argument 1 as a thread (`getco`).
#[inline]
fn get_co(state: &mut State) -> Result<Gc<Thread>, LuaError> {
    match state.arg(1) {
        Value::Thread(co) => Ok(co),
        _ => Err(state.type_error(1, "thread")),
    }
}

/// Argument 1 as a thread, the running thread if it is absent
/// (`getoptco`).
#[inline]
fn get_opt_co(state: &mut State) -> Result<Gc<Thread>, LuaError> {
    if state.arg_count() == 0 {
        Ok(state.thread_ref)
    } else {
        get_co(state)
    }
}

/// Runs `coroutine.create` (`luaB_cocreate`) or `coroutine.wrap`
/// (`luaB_cowrap`) in place from the fast interpreter (#151). Only runs when
/// `f` is a Lua or Rust function, `no_gc_stress` is set, no collector step is
/// due for the allocation, and the memory limit has room; otherwise returns
/// `None` so the general call handles errors, collection, memory limits and
/// hooks identically.
#[cfg(not(feature = "opcode-stats"))]
#[inline]
pub(super) fn call_fast(
    heap: &mut crate::heap::Heap,
    kind: crate::value::FastFn,
    f: Value,
    no_gc_stress: bool,
) -> Option<Value> {
    if !no_gc_stress || !is_function(f) {
        return None;
    }
    let extra = if kind == crate::value::FastFn::CoWrap {
        core::mem::size_of::<RustFunction>()
    } else {
        0
    };
    let bytes = heap.next_thread_bytes() + extra;
    if heap.debt() <= bytes as i64 || !heap.has_headroom(bytes) {
        return None;
    }
    // The fast interpreters only run while `hooks.mask == 0`, which means no
    // hook is active (`hooks.hook == false`), so the inherited hook state is
    // the default.
    let co = heap.alloc_thread(f, crate::value::HookState::default());
    if kind == crate::value::FastFn::CoWrap {
        let wrapped = heap.alloc(RustFunction {
            func: aux_wrap,
            upvalues: crate::value::RustUpvals::Inline1([Value::Thread(co)]),
            closure: None,
        });
        Some(Value::RustFunction(wrapped))
    } else {
        Some(Value::Thread(co))
    }
}

/// `coroutine.create(f)`: a new coroutine with body `f`
/// (`luaB_cocreate`).
fn create(state: &mut State) -> Result<usize, LuaError> {
    let f = state.arg(1);
    if !is_function(f) {
        return Err(state.type_error(1, "function"));
    }
    let thread_bytes = core::mem::size_of::<Thread>()
        + (BASIC_STACK_SIZE + EXTRA_STACK) * core::mem::size_of::<Value>();
    state.check_memory(thread_bytes)?;
    let co = state.new_thread(f);
    state.push(Value::Thread(co))?;
    Ok(1)
}

/// `coroutine.resume(co, ...)`: resumes `co` with the arguments and
/// returns `true` and the values it yields or returns, or `false` and the
/// error object (`luaB_coresume`).
fn resume(state: &mut State) -> Result<usize, LuaError> {
    let co = get_co(state)?;
    let narg = state.arg_count() - 1;
    match state.resume(co, narg)? {
        Some(n) => {
            // `first` is `func + 2`; overwrite `co` at `func + 1` in place
            // instead of rotating the results with `insert`.
            let first = state.thread.top - n;
            state.thread.stack[first - 1] = Value::Boolean(true);
            Ok(n + 1)
        }
        None => {
            let first = state.thread.top - 1; // the error object
            state.thread.stack[first - 1] = Value::Boolean(false);
            Ok(2)
        }
    }
}

/// `coroutine.wrap(f)`: a function that resumes a new coroutine with body
/// `f` (`luaB_cowrap`).
fn wrap(state: &mut State) -> Result<usize, LuaError> {
    create(state)?;
    let co = state.thread.stack[state.thread.top - 1];
    let f = state.heap.alloc(RustFunction {
        func: aux_wrap,
        upvalues: crate::value::RustUpvals::Inline1([co]),
        closure: None,
    });
    let top = state.thread.top;
    state.thread.stack[top - 1] = Value::RustFunction(f);
    Ok(1)
}

/// A function made by `coroutine.wrap`: resumes its coroutine with the
/// arguments and returns what it yields or returns. An error is raised
/// again, a string with the position of the caller, after the
/// to-be-closed variables of the dead coroutine are closed
/// (`auxwrap`).
pub(super) fn aux_wrap(state: &mut State) -> Result<usize, LuaError> {
    let Value::Thread(co) = state.rust_upvalue(0)? else {
        unreachable!("the upvalue of a wrap function is its coroutine")
    };
    let narg = state.arg_count();
    if let Some(n) = state.resume(co, narg)? {
        return Ok(n);
    }
    Err(finish_aux_wrap_error(state, co)?)
}

/// Finishes an error from a `coroutine.wrap` resume (`auxwrap` error path):
/// closes `co`'s to-be-closed variables if it died of an error, preserves
/// [`Status::Memory`], prefixes string errors with the caller's position
/// (`where_(1)`), and returns the [`LuaError`] to raise in the resumer.
/// The error object must be at `state.thread.stack[state.thread.top - 1]`.
pub(super) fn finish_aux_wrap_error(
    state: &mut State,
    co: Gc<Thread>,
) -> Result<LuaError, LuaError> {
    let mut err_status = None;
    if let ThreadStatus::Error(status) = state.heap.get(co)?.status {
        err_status = Some(status);
        // The coroutine died: close its variables. Closing reports the
        // error again, or the error of a failed `__close`.
        if let Some(obj) = state.close_thread(co)? {
            let top = state.thread.top;
            state.thread.stack[top - 1] = obj;
        }
    }
    if err_status == Some(Status::Memory) {
        return Ok(state.memory_error());
    }
    let mut obj = state.thread.stack[state.thread.top - 1];
    if let Value::String(s) = obj {
        let mut text = state.where_(1);
        text.extend_from_slice(state.heap.get(s)?.as_bytes());
        obj = Value::String(state.heap.new_string(&text));
        let top = state.thread.top;
        state.thread.stack[top - 1] = obj;
    }
    Ok(state.error_msg(obj))
}

/// `coroutine.yield(...)`: suspends the running coroutine; the arguments
/// are the results of the resume (`luaB_yield`).
fn yield_(state: &mut State) -> Result<usize, LuaError> {
    let n = state.arg_count();
    Err(state.yield_k(n, None))
}

/// `coroutine.status(co)`: `"running"`, `"suspended"`, `"normal"` or
/// `"dead"` (`luaB_costatus`).
fn status(state: &mut State) -> Result<usize, LuaError> {
    let co = get_co(state)?;
    let name = state.co_status(co)?.name();
    let s = state.heap.new_string(name.as_bytes());
    state.push(Value::String(s))?;
    Ok(1)
}

/// `coroutine.isyieldable([co])`: whether `co` (default: the running
/// thread) can yield (`luaB_yieldable`).
fn isyieldable(state: &mut State) -> Result<usize, LuaError> {
    let co = get_opt_co(state)?;
    let yieldable = state.is_yieldable(co)?;
    state.push(Value::Boolean(yieldable))?;
    Ok(1)
}

/// `coroutine.running()`: the running thread and whether it is the main
/// thread (`luaB_corunning`).
fn running(state: &mut State) -> Result<usize, LuaError> {
    let co = state.thread_ref;
    state.push(Value::Thread(co))?;
    state.push(Value::Boolean(co == state.main_thread))?;
    Ok(2)
}

/// `coroutine.close([co])`: closes `co` (default: the running coroutine),
/// which must be suspended or dead, or the running coroutine itself, and
/// returns `true`, or `false` and the error object if it died of an error
/// or closing failed (`luaB_close`).
fn close(state: &mut State) -> Result<usize, LuaError> {
    let co = get_opt_co(state)?;
    match state.co_status(co)? {
        CoStatus::Dead | CoStatus::Suspended => match state.close_thread(co)? {
            None => {
                state.push(Value::Boolean(true))?;
                Ok(1)
            }
            Some(obj) => {
                state.push(Value::Boolean(false))?;
                state.push(obj)?;
                Ok(2)
            }
        },
        CoStatus::Normal => Err(state.l_error(b"cannot close a normal coroutine")),
        CoStatus::Running => {
            if co == state.main_thread {
                return Err(state.l_error(b"cannot close main thread"));
            }
            // Closing itself does not return.
            state.close_thread(co)?;
            unreachable!("closing the running coroutine unwinds to its resume")
        }
    }
}
