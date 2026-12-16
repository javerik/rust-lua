//! The base library (`lbaselib.c`, manual §6.1): every base function,
//! `_G` and `_VERSION`.
//!
//! `print`, `assert`, `pcall`, `xpcall` and `error` are the primitives of
//! [`builtins`](super::builtins); this module registers them with the rest
//! and adds the functions that only the library needs.

use alloc::vec::Vec;

use super::builtins::{self, is_function};
use super::chunkload::LoadResult;
use super::debug::as_number;
use super::{LuaError, State};
use crate::heap::{Gc, GcRef};
use crate::number::{Number, is_space, str_to_number};
use crate::value::{Continuation, FastFn, KStatus, LuaFunction, RustFn, Value};

/// The functions of the library (`base_funcs`), in the reference order.
const FUNCS: [(&str, RustFn); 22] = [
    ("assert", builtins::assert),
    ("collectgarbage", collectgarbage),
    ("dofile", dofile),
    ("error", builtins::error),
    ("getmetatable", getmetatable),
    ("loadfile", loadfile),
    ("load", load),
    ("next", next),
    ("pairs", pairs),
    ("pcall", builtins::pcall),
    ("print", builtins::print),
    ("warn", warn),
    ("rawequal", rawequal),
    ("rawlen", rawlen),
    ("rawget", rawget),
    ("rawset", rawset),
    ("select", select),
    ("setmetatable", setmetatable),
    ("tonumber", tonumber),
    ("tostring", tostring),
    ("type", type_),
    ("xpcall", builtins::xpcall),
];

/// Sets the globals of the base library (`luaopen_base`): the functions,
/// `_G` and `_VERSION`, and `package.loaded._G`.
pub(super) fn open(state: &mut State) {
    for &(name, func) in &FUNCS {
        // The built-ins `OP_CALL` may run in place (#149).
        let fast = match name {
            "type" => FastFn::Type,
            "rawequal" => FastFn::RawEqual,
            "rawlen" => FastFn::RawLen,
            "rawget" => FastFn::RawGet,
            "setmetatable" => FastFn::SetMetatable,
            "pcall" => FastFn::PCall,
            "xpcall" => FastFn::XPCall,
            _ => FastFn::None,
        };
        state.register_fast(name, func, fast);
    }
    // The reference pushes the same light C function as the iterator on
    // every call, so `ipairs{} == ipairs{}` holds. Rust functions are heap
    // objects, so keep one iterator as an upvalue of `ipairs` (the global
    // roots the closure, which traces it) instead of allocating a new one.
    let aux = state.new_rust_function(ipairs_aux, Vec::new());
    let ipairs_fn = state.new_rust_function(ipairs, alloc::vec![aux]);
    let _ = state.set_global("ipairs", ipairs_fn);
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    {
        let next_h = match state.raw_get_str(state.globals, "next") {
            Ok(Value::RustFunction(h)) => Some(h),
            _ => None,
        };
        let aux_h = match aux {
            Value::RustFunction(h) => Some(h),
            _ => None,
        };
        state.heap.set_base_iterators(next_h, aux_h);
    }
    let globals = Value::Table(state.globals);
    // A string key and a live table: these cannot fail.
    let _ = state.set_global("_G", globals);
    let version = state.string_value(b"Lua 5.5");
    let _ = state.set_global("_VERSION", version);
    let _ = state.set_loaded("_G", globals);
}

/// `collectgarbage([opt [, arg]])` (`luaB_collectgarbage`, `lua_gc`): the
/// collector options of the manual §6.1. `step` runs even when `stop`
/// turned automatic collection off, and the two modes report the previous
/// one (a state starts incremental, as `lua_newstate`; the standalone
/// interpreter switches to generational like `lua.c`). Inside a finalizer
/// every option fails.
fn collectgarbage(state: &mut State) -> Result<usize, LuaError> {
    const OPTIONS: [&str; 9] = [
        "stop",
        "restart",
        "collect",
        "count",
        "step",
        "isrunning",
        "generational",
        "incremental",
        "param",
    ];
    const PARAMS: [&str; 6] = [
        "minormul",
        "majorminor",
        "minormajor",
        "pause",
        "stepmul",
        "stepsize",
    ];
    let option = state.check_option(1, Some("collect"), &OPTIONS)?;
    // Inside a finalizer or while the state closes `lua_gc` returns -1
    // for every option (`GCSTPGC`, `GCSTPCLS`): `param` returns it, the
    // others fail. The arguments are still checked.
    let stopped = state.gc_stopped_internally();
    match option {
        4 if stopped => {
            state.opt_integer(2, 0)?;
            state.push(Value::Nil)?;
        }
        8 if stopped => {
            state.check_option(2, None, &PARAMS)?;
            state.opt_integer(3, -1)?;
            state.push(Value::Integer(-1))?;
        }
        _ if stopped => state.push(Value::Nil)?,
        0 => {
            state.gc_running = false;
            state.push(Value::Integer(0))?;
        }
        1 => {
            // `luaE_setdebt(g, 0)`: the next safe point steps.
            state.heap.set_debt(0);
            state.gc_running = true;
            state.push(Value::Integer(0))?;
        }
        2 => {
            state.collect_garbage();
            state.push(Value::Integer(0))?;
        }
        3 => {
            // `LUA_GCCOUNT` and `LUA_GCCOUNTB`: whole KiB and the rest.
            let bytes = state.heap.total_bytes();
            let kb = (bytes >> 10) as f64 + (bytes & 0x3ff) as f64 / 1024.0;
            state.push(Value::Float(kb))?;
        }
        4 => {
            let n = state.opt_integer(2, 0)?;
            let finished = state.collect_step(n);
            state.push(Value::Boolean(finished))?;
        }
        5 => {
            let running = state.gc_running;
            state.push(Value::Boolean(running))?;
        }
        6 | 7 => {
            let name: &[u8] = if state.heap.gc_kind() == crate::heap::GcKind::Incremental {
                b"incremental"
            } else {
                b"generational"
            };
            state.change_gc_mode(option == 6);
            let value = state.string_value(name);
            state.push(value)?;
        }
        8 => {
            let param = state.check_option(2, None, &PARAMS)?;
            let value = state.opt_integer(3, -1)?;
            let old = state.heap.set_gc_param(param, value);
            state.push(Value::Integer(old))?;
        }
        _ => unreachable!("check_option returns a valid index"),
    }
    Ok(1)
}

/// `dofile([filename])`: runs the file (or standard input) and returns its
/// results; an error loading it is raised (`luaB_dofile`).
fn dofile(state: &mut State) -> Result<usize, LuaError> {
    let name = state.opt_string(1, None)?;
    let func = state.ci().func;
    // `lua_settop(L, 1)`: keep only the file name.
    let first = state.arg(1);
    state.thread.stack[func + 1] = first;
    state.thread.top = func + 2;
    match state.load_file(name.as_deref(), b"bt") {
        Ok(f) => {
            state.thread.stack[func + 2] = Value::LuaFunction(f);
            state.thread.top = func + 3;
            state.call_k(
                func + 2,
                -1,
                Some(Continuation {
                    func: dofile_cont,
                    ctx: 0,
                }),
            )?;
            Ok(state.arg_count() - 1)
        }
        Err(msg) => {
            let value = state.string_value(&msg);
            Err(state.error_msg(value))
        }
    }
}

/// The continuation of `dofile` (`dofilecont`): all values above the file
/// name.
fn dofile_cont(state: &mut State, _: KStatus, _: usize) -> Result<usize, LuaError> {
    Ok(state.arg_count() - 1)
}

/// `loadfile([filename [, mode [, env]]])`: like `dofile`, but returns the
/// function, or `nil` and the error message (`luaB_loadfile`).
fn loadfile(state: &mut State) -> Result<usize, LuaError> {
    let name = state.opt_string(1, None)?;
    let mode_buf = get_mode(state, 2)?;
    let mode: &[u8] = mode_buf.as_deref().unwrap_or(b"bt");
    let env = if state.arg_missing(3) {
        None
    } else {
        Some(state.arg(3))
    };
    let result = state.load_file(name.as_deref(), mode);
    finish_load(state, result, env)
}

/// `load(chunk [, chunkname [, mode [, env]]])`: loads a string or the
/// chunks a reader function returns; returns the function, or `nil` and
/// the error message (`luaB_load`).
fn load(state: &mut State) -> Result<usize, LuaError> {
    let mode_buf = get_mode(state, 3)?;
    let mode: &[u8] = mode_buf.as_deref().unwrap_or(b"bt");
    let env = if state.arg_missing(4) {
        None
    } else {
        Some(state.arg(4))
    };
    let first = state.arg(1);
    let result = if let Value::String(s) = first {
        let proto_res = {
            let s_bytes = state.heap.get(s)?.as_bytes();
            let arg2 = state.arg(2);
            let name_bytes = if state.arg_missing(2) || arg2.is_nil() {
                Some(s_bytes)
            } else if let Value::String(n) = arg2 {
                Some(state.heap.get(n)?.as_bytes())
            } else {
                None
            };
            let max_levels = state.max_c_calls as usize;
            name_bytes.map(|name| super::chunkload::parse_chunk(s_bytes, name, mode, max_levels))
        };
        if let Some(res) = proto_res {
            res.map(|proto| state.load(proto))
        } else {
            let source = state.check_string(1)?;
            let name = state.opt_string(2, None)?.unwrap_or_else(|| source.clone());
            state.load_buffer(&source, &name, mode)
        }
    } else if !state.arg_missing(1) && as_number(first).is_some() {
        let source = state.check_string(1)?;
        let name = state.opt_string(2, None)?.unwrap_or_else(|| source.clone());
        state.load_buffer(&source, &name, mode)
    } else {
        if !is_function(first) {
            return Err(state.type_error(1, "function"));
        }
        let name = state
            .opt_string(2, None)?
            .unwrap_or_else(|| b"=(load)".to_vec());
        state.load_reader(first, &name, mode)?
    };
    finish_load(state, result, env)
}

/// The `mode` argument of `load` and `loadfile` (`getMode`): `None` means
/// the default `bt`, and `B` is rejected because Lua code cannot use fixed
/// buffers.
fn get_mode(state: &mut State, arg: usize) -> Result<Option<Vec<u8>>, LuaError> {
    match state.opt_string(arg, None)? {
        Some(mode) => {
            if mode.contains(&b'B') {
                return Err(state.arg_error(arg, b"invalid mode"));
            }
            Ok(Some(mode))
        }
        None => Ok(None),
    }
}

/// The result of `load`/`loadfile` (`load_aux`): the function with `env`
/// as its first upvalue, or `nil` and the error message.
fn finish_load(
    state: &mut State,
    result: LoadResult,
    env: Option<Value>,
) -> Result<usize, LuaError> {
    match result {
        Ok(f) => {
            if let Some(env) = env {
                set_env(state, f, env)?;
            }
            state.push(Value::LuaFunction(f))?;
            Ok(1)
        }
        Err(msg) => {
            state.push(Value::Nil)?;
            let value = state.string_value(&msg);
            state.push(value)?;
            Ok(2)
        }
    }
}

/// Sets the first upvalue (`_ENV`) of a loaded chunk (`lua_setupvalue`),
/// doing nothing if it has none.
fn set_env(state: &mut State, f: Gc<LuaFunction>, env: Value) -> Result<(), LuaError> {
    let upvalue = state.heap.get(f)?.upvals.first().copied();
    if let Some(upvalue) = upvalue {
        state.upval_set(upvalue, env)?;
    }
    Ok(())
}

/// `getmetatable(v)`: the `__metatable` field if the metatable has one,
/// else the metatable, else `nil` (`luaB_getmetatable`).
fn getmetatable(state: &mut State) -> Result<usize, LuaError> {
    state.check_any(1)?;
    let value = state.arg(1);
    let Some(mt) = state.metatable(value)? else {
        state.push(Value::Nil)?;
        return Ok(1);
    };
    let key = Value::String(state.heap.new_string(b"__metatable"));
    let protected = state.heap.table_get(mt, key)?;
    if protected.is_nil() {
        state.push(Value::Table(mt))?;
    } else {
        state.push(protected)?;
    }
    Ok(1)
}

/// `setmetatable(table, metatable)`: sets the metatable of a table and
/// returns it; a protected metatable cannot change (`luaB_setmetatable`).
fn setmetatable(state: &mut State) -> Result<usize, LuaError> {
    // Fast path for the overwhelmingly common `setmetatable(fresh_table, mt)`:
    // avoids separate `cur_mt` lookup, `argexpected`, and extra `push` check.
    if state.arg_count() >= 2 {
        if let (Value::Table(table), Value::Table(mt)) = (state.arg(1), state.arg(2)) {
            let has_cur = state.heap.get(table)?.metatable().is_some();
            if !has_cur {
                state.heap.set_metatable_table(table, Some(mt))?;
                state.heap.check_finalizer(GcRef::Table(table), Some(mt));
                let th = &mut *state.thread;
                let top = th.top;
                th.stack[top] = Value::Table(table);
                th.top = top + 1;
                return Ok(1);
            }
        }
    }
    let table = state.check_table(1)?;
    let mt = state.arg(2);
    state.argexpected(
        matches!(mt, Value::Nil | Value::Table(_)),
        2,
        "nil or table",
    )?;
    let cur_mt = state.heap.get(table)?.metatable();
    if cur_mt.is_some()
        && state
            .get_metafield(Value::Table(table), "__metatable")?
            .is_some()
    {
        return Err(state.l_error(b"cannot change a protected metatable"));
    }
    let new = match mt {
        Value::Table(h) => Some(h),
        _ => None,
    };
    state.heap.set_metatable_table(table, new)?;
    state.heap.check_finalizer(GcRef::Table(table), new);
    state.push(Value::Table(table))?;
    Ok(1)
}

/// `rawequal(v1, v2)`: equality without metamethods (`luaB_rawequal`).
fn rawequal(state: &mut State) -> Result<usize, LuaError> {
    state.check_any(1)?;
    state.check_any(2)?;
    let equal = state.heap.raw_equal(state.arg(1), state.arg(2))?;
    state.push(Value::Boolean(equal))?;
    Ok(1)
}

/// `rawlen(v)`: the length of a table or string without metamethods
/// (`luaB_rawlen`).
fn rawlen(state: &mut State) -> Result<usize, LuaError> {
    let value = state.arg(1);
    let ok = !state.arg_missing(1) && matches!(value, Value::Table(_) | Value::String(_));
    state.argexpected(ok, 1, "table or string")?;
    let len = match value {
        Value::Table(t) => state.heap.table_len(t)?,
        Value::String(s) => i64::try_from(state.heap.get(s)?.len()).unwrap_or(i64::MAX),
        _ => unreachable!("checked above"),
    };
    state.push(Value::Integer(len))?;
    Ok(1)
}

/// `rawget(table, index)`: a raw table read (`luaB_rawget`).
fn rawget(state: &mut State) -> Result<usize, LuaError> {
    let table = state.check_table(1)?;
    state.check_any(2)?;
    let value = state.heap.table_get(table, state.arg(2))?;
    state.push(value)?;
    Ok(1)
}

/// `rawset(table, index, value)`: a raw table write, returning the table
/// (`luaB_rawset`).
fn rawset(state: &mut State) -> Result<usize, LuaError> {
    let table = state.check_table(1)?;
    state.check_any(2)?;
    state.check_any(3)?;
    state.table_set(table, state.arg(2), state.arg(3))?;
    state.push(Value::Table(table))?;
    Ok(1)
}

/// `next(table [, index])`: the next field in a traversal (`luaB_next`).
fn next(state: &mut State) -> Result<usize, LuaError> {
    let table = state.check_table(1)?;
    let key = state.arg(2);
    let entry = state
        .heap
        .table_next(table, key)
        .map_err(|e| state.runerror(e.message()))?;
    match entry {
        Some((k, v)) => {
            state.push(k)?;
            state.push(v)?;
            Ok(2)
        }
        None => {
            state.push(Value::Nil)?;
            Ok(1)
        }
    }
}

/// `pairs(table)`: `next`, the table and `nil`, or what the `__pairs`
/// metamethod returns (`luaB_pairs`).
fn pairs(state: &mut State) -> Result<usize, LuaError> {
    state.check_any(1)?;
    let table = state.arg(1);
    match state.get_metafield(table, "__pairs")? {
        None => {
            let globals = state.globals;
            let next = state.raw_get_str(globals, "next")?;
            state.push(next)?;
            state.push(table)?;
            state.push(Value::Nil)?;
            state.push(Value::Nil)?;
            Ok(4)
        }
        Some(tm) => {
            let slot = state.thread.top;
            state.check_stack(3)?;
            state.thread.stack[slot] = tm;
            state.thread.stack[slot + 1] = table;
            state.thread.top = slot + 2;
            state.call_k(
                slot,
                4,
                Some(Continuation {
                    func: pairs_cont,
                    ctx: 0,
                }),
            )?;
            Ok(4)
        }
    }
}

/// The continuation of `pairs` (`pairscont`): the metamethod did the work
/// and its four results are on the stack.
fn pairs_cont(_: &mut State, _: KStatus, _: usize) -> Result<usize, LuaError> {
    Ok(4)
}

/// `ipairs(table)`: the iterator `ipairs_aux`, the table and `0`
/// (`luaB_ipairs`). The iterator is the upvalue set by
/// [`open`](self), so every call returns the same function.
fn ipairs(state: &mut State) -> Result<usize, LuaError> {
    state.check_any(1)?;
    let table = state.arg(1);
    let aux = state.rust_upvalue(0)?;
    state.push(aux)?;
    state.push(table)?;
    state.push(Value::Integer(0))?;
    Ok(3)
}

/// The iterator of `ipairs` (`ipairsaux`): the next index and `t[i]`, or
/// only the index when `t[i]` is `nil`.
fn ipairs_aux(state: &mut State) -> Result<usize, LuaError> {
    let i = state.check_integer(2)?.wrapping_add(1);
    state.push(Value::Integer(i))?;
    let table = state.arg(1);
    let value = state.get_index(table, Value::Integer(i))?;
    state.push(value)?;
    if value.is_nil() {
        // The top value is `nil`, so the generic `for` stops.
        Ok(1)
    } else {
        Ok(2)
    }
}

/// `select(index, ...)`: the arguments after `index`; a first argument
/// starting with `#` gives the number of arguments (`luaB_select`).
fn select(state: &mut State) -> Result<usize, LuaError> {
    let n = state.arg_count();
    if let Value::String(s) = state.arg(1) {
        if !state.arg_missing(1) && state.heap.get(s)?.as_bytes().first() == Some(&b'#') {
            state.push(Value::Integer(i64::try_from(n).unwrap_or(i64::MAX) - 1))?;
            return Ok(1);
        }
    }
    let mut i = state.check_integer(1)?;
    if i < 0 {
        i += i64::try_from(n).unwrap_or(i64::MAX);
    } else if i > i64::try_from(n).unwrap_or(i64::MAX) {
        i = i64::try_from(n).unwrap_or(i64::MAX);
    }
    if i < 1 {
        return Err(state.arg_error(1, b"index out of range"));
    }
    Ok(n - usize::try_from(i).unwrap_or(n))
}

/// `tonumber(v [, base])`: `v` as a number, or `nil`; with a base, `v`
/// must be a string and is read in that base (`luaB_tonumber`).
fn tonumber(state: &mut State) -> Result<usize, LuaError> {
    if state.arg_missing(2) || state.arg(2).is_nil() {
        let value = state.arg(1);
        if !state.arg_missing(1) && matches!(value, Value::Integer(_) | Value::Float(_)) {
            state.push(value)?;
            return Ok(1);
        }
        if let Value::String(s) = value {
            if let Some(n) = str_to_number(state.heap.get(s)?.as_bytes()) {
                push_number_value(state, n)?;
                return Ok(1);
            }
        }
        state.check_any(1)?;
        state.push(Value::Nil)?;
        return Ok(1);
    }
    let base = state.check_integer(2)?;
    let string = match state.arg(1) {
        Value::String(s) if !state.arg_missing(1) => state.heap.get(s)?.as_bytes().to_vec(),
        _ => return Err(state.type_error(1, "string")),
    };
    if !(2..=36).contains(&base) {
        return Err(state.arg_error(2, b"base out of range"));
    }
    match b_str2int(&string, u32::try_from(base).unwrap_or(10)) {
        Some(n) => state.push(Value::Integer(n))?,
        None => state.push(Value::Nil)?,
    }
    Ok(1)
}

/// A number as a value (`pushnumber`).
fn push_number_value(state: &mut State, n: Number) -> Result<(), LuaError> {
    match n {
        Number::Int(i) => state.push(Value::Integer(i)),
        Number::Float(f) => state.push(Value::Float(f)),
    }
}

/// Reads an integer in `base` (`b_str2int`): surrounding spaces, an
/// optional sign, then alphanumeric digits. The result wraps around like
/// the reference's unsigned arithmetic. `None` if the text is not a valid
/// numeral in the base.
fn b_str2int(s: &[u8], base: u32) -> Option<i64> {
    let mut i = 0;
    while i < s.len() && is_space(s[i]) {
        i += 1;
    }
    let mut negative = false;
    if i < s.len() {
        match s[i] {
            b'-' => {
                negative = true;
                i += 1;
            }
            b'+' => i += 1,
            _ => {}
        }
    }
    if i >= s.len() || !s[i].is_ascii_alphanumeric() {
        return None;
    }
    let mut n: u64 = 0;
    while i < s.len() && s[i].is_ascii_alphanumeric() {
        let c = s[i];
        let digit = if c.is_ascii_digit() {
            u32::from(c - b'0')
        } else {
            u32::from(c.to_ascii_uppercase() - b'A') + 10
        };
        if digit >= base {
            return None;
        }
        n = n
            .wrapping_mul(u64::from(base))
            .wrapping_add(u64::from(digit));
        i += 1;
    }
    while i < s.len() && is_space(s[i]) {
        i += 1;
    }
    if i != s.len() {
        return None;
    }
    let n = if negative { 0u64.wrapping_sub(n) } else { n };
    Some(n as i64)
}

/// `tostring(v)`: `v` as a string, through `__tostring` when present
/// (`luaB_tostring`).
fn tostring(state: &mut State) -> Result<usize, LuaError> {
    state.check_any(1)?;
    let value = state.arg(1);
    let mut buf = Vec::new();
    state.push_tostring(&mut buf, value)?;
    let s = state.heap.new_string(&buf);
    state.push(Value::String(s))?;
    Ok(1)
}

/// `type(v)`: the type name of `v` (`luaB_type`).
fn type_(state: &mut State) -> Result<usize, LuaError> {
    if state.arg_missing(1) {
        return Err(state.arg_error(1, b"value expected"));
    }
    // The names are made once per state (`luaT_typenames_`).
    let value = Value::String(state.fast_fns.type_names[state.arg(1).type_index()]);
    state.push(value)?;
    Ok(1)
}

/// `warn(msg, ...)`: emits a warning, with `@on`/`@off` control messages
/// (`luaB_warn`).
fn warn(state: &mut State) -> Result<usize, LuaError> {
    let n = state.arg_count();
    // Check all arguments first, so an error cannot leave a warning half
    // written.
    state.check_string(1)?;
    for i in 2..=n {
        state.check_string(i)?;
    }
    for i in 1..n {
        let message = state.check_string(i)?;
        state.warn(&message, true);
    }
    let message = state.check_string(n)?;
    state.warn(&message, false);
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::b_str2int;

    #[test]
    fn integers_in_any_base() {
        assert_eq!(b_str2int(b"10", 2), Some(2));
        assert_eq!(b_str2int(b"ff", 16), Some(255));
        assert_eq!(b_str2int(b" z ", 36), Some(35));
        assert_eq!(b_str2int(b"-10", 8), Some(-8));
        assert_eq!(b_str2int(b"+10", 10), Some(10));
        assert_eq!(b_str2int(b"2", 2), None);
        assert_eq!(b_str2int(b"10x", 10), None);
        assert_eq!(b_str2int(b"1 0", 10), None);
        assert_eq!(b_str2int(b"", 10), None);
        assert_eq!(b_str2int(b"   ", 10), None);
        assert_eq!(b_str2int(b"-", 10), None);
        // The reference's unsigned arithmetic wraps around.
        assert_eq!(b_str2int(b"ffffffffffffffff", 16), Some(-1));
    }
}
