//! The debug library (`ldblib.c`, manual §6.10): `debug.debug`,
//! `gethook`/`sethook`, `getinfo`, `getlocal`/`setlocal`,
//! `getmetatable`/`setmetatable`, `getregistry`, `getupvalue`/`setupvalue`,
//! `upvalueid`/`upvaluejoin`, `getuservalue`/`setuservalue` and
//! `traceback`.
//!
//! Every function of §6.10 is here. The functions that take an optional
//! `thread` first argument inspect that thread's frames: the running
//! thread's are in [`State::thread`], the others' in their heap objects
//! ([`State::thread_of`]).
//!
//! Differences from the reference that follow from the port:
//!
//! - `debug.upvalueid` returns a light userdata that identifies the
//!   upvalue (built from its handle, see [`upvalue_id`]), not an address.
//! - `debug.gethook` never returns `"external hook"`: the only hooks are
//!   the ones `debug.sethook` sets. The embedding API's interrupt handle is
//!   not a hook of a thread.
//! - `debug.debug` reads its commands from [`State::debug_input`], standard
//!   input with the `std` feature. Without `std` there is no input, so it
//!   returns at once.

use alloc::vec::Vec;

use super::builtins::is_function;
use super::debug::{current_pc, level_frame, local_name};
use super::hook::HOOKKEY;
use super::{LuaError, State};
use crate::chunkid::chunk_id;
use crate::heap::Gc;
use crate::table::Table;
use crate::value::hook::{MASKCALL, MASKCOUNT, MASKLINE, MASKRET};
use crate::value::{RustFn, Thread, Value, cist};

/// The functions of the library (`dblib`).
const FUNCS: [(&str, RustFn); 16] = [
    ("debug", db_debug),
    ("getuservalue", db_getuservalue),
    ("gethook", db_gethook),
    ("getinfo", db_getinfo),
    ("getlocal", db_getlocal),
    ("getregistry", db_getregistry),
    ("getmetatable", db_getmetatable),
    ("getupvalue", db_getupvalue),
    ("upvaluejoin", db_upvaluejoin),
    ("upvalueid", db_upvalueid),
    ("setuservalue", db_setuservalue),
    ("sethook", db_sethook),
    ("setlocal", db_setlocal),
    ("setmetatable", db_setmetatable),
    ("setupvalue", db_setupvalue),
    ("traceback", db_traceback),
];

/// Sets the global `debug` to the library table (`luaopen_debug`).
pub(super) fn open(state: &mut State) {
    // Nothing here is a safe point, so the new objects need no roots.
    let lib = state.heap.alloc(Table::with_capacity(0, FUNCS.len()));
    for (name, func) in FUNCS {
        let f = state.new_rust_function(func, Vec::new());
        // A string key and a live table: this cannot fail.
        let _ = state.raw_set_str(lib, name, f);
    }
    let _ = state.set_global("debug", Value::Table(lib));
    // `luaL_requiref`: the library is also in `package.loaded`.
    let _ = state.set_loaded("debug", Value::Table(lib));
}

/// An optional thread as the first argument (`getthread`): the thread and
/// the number of arguments before the others (1 with a thread, else 0).
fn get_thread(state: &mut State) -> (Gc<Thread>, usize) {
    match state.arg(1) {
        Value::Thread(co) if !state.arg_missing(1) => {
            #[cfg(all(
                not(debug_assertions),
                not(feature = "opcode-stats"),
                feature = "lib-coroutine"
            ))]
            if co != state.thread_ref && !state.flat_resumes.is_empty() {
                state.materialize_flat_frame(co);
            }
            (co, 1)
        }
        _ => (state.thread_ref, 0),
    }
}

/// Argument `arg` as an `int` (`(int)luaL_checkinteger`).
fn check_int(state: &mut State, arg: usize) -> Result<i32, LuaError> {
    Ok(state.check_integer(arg)? as i32)
}

/// Argument `arg` as an `int`, `default` if absent (`(int)luaL_optinteger`).
fn opt_int(state: &mut State, arg: usize, default: i32) -> Result<i32, LuaError> {
    Ok(state.opt_integer(arg, i64::from(default))? as i32)
}

/// Argument `arg` must be a function (`luaL_checktype` with
/// `LUA_TFUNCTION`).
fn check_function(state: &mut State, arg: usize) -> Result<Value, LuaError> {
    let f = state.arg(arg);
    if state.arg_missing(arg) || !is_function(f) {
        return Err(state.type_error(arg, "function"));
    }
    Ok(f)
}

/// The frame of `co` at `level` (`lua_getstack`), `None` if there is no
/// such level.
fn get_stack(state: &State, co: Gc<Thread>, level: i32) -> Result<Option<usize>, LuaError> {
    let Ok(level) = usize::try_from(level) else {
        return Ok(None);
    };
    Ok(level_frame(state.thread_of(co)?, level))
}

/// Pushes `bytes` as a string, or `nil` for `None` (`lua_pushstring`).
fn push_opt_str(state: &mut State, bytes: Option<&[u8]>) -> Result<(), LuaError> {
    let v = match bytes {
        Some(b) => state.new_string(b),
        None => Value::Nil,
    };
    state.push(v)
}

// ----------------------------------------------------------------------
// Registry and metatables
// ----------------------------------------------------------------------

/// `debug.getregistry()`: the registry table (`db_getregistry`).
fn db_getregistry(state: &mut State) -> Result<usize, LuaError> {
    state.push(Value::Table(state.registry))?;
    Ok(1)
}

/// `debug.getmetatable(value)`: the metatable of `value`, ignoring
/// `__metatable` (`db_getmetatable`).
fn db_getmetatable(state: &mut State) -> Result<usize, LuaError> {
    state.check_any(1)?;
    let mt = state.metatable(state.arg(1))?;
    state.push(mt.map_or(Value::Nil, Value::Table))?;
    Ok(1)
}

/// `debug.setmetatable(value, table)`: sets the metatable of `value`,
/// which for other types than tables and userdata is the metatable of the
/// type, and returns `value` (`db_setmetatable`, `lua_setmetatable`). The
/// store goes through the barrier and registers a `__gc` finalizer.
fn db_setmetatable(state: &mut State) -> Result<usize, LuaError> {
    let mt = state.arg(2);
    let ok = !state.arg_missing(2) && matches!(mt, Value::Nil | Value::Table(_));
    state.argexpected(ok, 2, "nil or table")?;
    let mt = match mt {
        Value::Table(t) => Some(t),
        _ => None,
    };
    let obj = state.arg(1);
    if state.heap.set_metatable(obj, mt)? {
        if let Some(r) = obj.gc_ref() {
            state.heap.check_finalizer(r, mt);
        }
    } else {
        // The per-type metatables are roots; they need no barrier.
        state.type_metatables[State::type_metatable_index(obj)] = mt;
    }
    state.push(obj)?;
    Ok(1)
}

/// `debug.getuservalue(u [, n])`: user value `n` (1) of `u` and `true`,
/// or `nil` if `u` is not a full userdata or has no user value `n`
/// (`db_getuservalue`).
fn db_getuservalue(state: &mut State) -> Result<usize, LuaError> {
    let n = opt_int(state, 2, 1)?;
    let Value::Userdata(u) = state.arg(1) else {
        state.push(Value::Nil)?; // `luaL_pushfail`
        return Ok(1);
    };
    match state.user_value(u, usize::try_from(n).unwrap_or(0))? {
        Some(v) => {
            state.push(v)?;
            state.push(Value::Boolean(true))?;
            Ok(2)
        }
        None => {
            state.push(Value::Nil)?; // `LUA_TNONE` pushes `nil`
            Ok(1)
        }
    }
}

/// `debug.setuservalue(u, value [, n])`: sets user value `n` (1) of `u`
/// and returns `u`, or `nil` if `u` has no user value `n`
/// (`db_setuservalue`). The store goes through the barrier.
fn db_setuservalue(state: &mut State) -> Result<usize, LuaError> {
    let n = opt_int(state, 3, 1)?;
    let Value::Userdata(u) = state.arg(1) else {
        return Err(state.type_error(1, "userdata"));
    };
    state.check_any(2)?;
    let v = state.arg(2);
    if state.set_user_value(u, usize::try_from(n).unwrap_or(0), v)? {
        state.push(Value::Userdata(u))?;
    } else {
        state.push(Value::Nil)?;
    }
    Ok(1)
}

// ----------------------------------------------------------------------
// Frames: `getinfo`, `getlocal`, `setlocal`
// ----------------------------------------------------------------------

/// Sets the string field `k` of `t` to `v` (`settabss`); `None` sets no
/// field, as storing `nil` does.
fn set_str(state: &mut State, t: Gc<Table>, k: &str, v: Option<&[u8]>) -> Result<(), LuaError> {
    if let Some(v) = v {
        let v = state.new_string(v);
        state.raw_set_str(t, k, v)?;
    }
    Ok(())
}

/// Sets the integer field `k` of `t` to `v` (`settabsi`).
fn set_int(state: &mut State, t: Gc<Table>, k: &str, v: i64) -> Result<(), LuaError> {
    state.raw_set_str(t, k, Value::Integer(v))
}

/// Sets the boolean field `k` of `t` to `v` (`settabsb`).
fn set_bool(state: &mut State, t: Gc<Table>, k: &str, v: bool) -> Result<(), LuaError> {
    state.raw_set_str(t, k, Value::Boolean(v))
}

/// `debug.getinfo([thread,] f [, what])`: a table with information about a
/// function, or about the function running at level `f` of the thread
/// (`db_getinfo`, `lua_getinfo`). `what` selects the fields (default
/// `flnSrtu`): `S` source, `l` current line, `u` upvalues and parameters,
/// `n` name, `r` transferred values, `t` tail call, `L` active lines, `f`
/// the function.
fn db_getinfo(state: &mut State) -> Result<usize, LuaError> {
    let (co, arg) = get_thread(state);
    let options = state
        .opt_string(arg + 2, Some(b"flnSrtu"))?
        .unwrap_or_default();
    if options.first() == Some(&b'>') {
        return Err(state.arg_error(arg + 2, b"invalid option '>'"));
    }
    let target = state.arg(arg + 1);
    let (ci, func) = if !state.arg_missing(arg + 1) && is_function(target) {
        // `lua_pushfstring(L, ">%s", options)` stays on the stack, which a
        // return hook sees.
        let mut opts = b">".to_vec();
        opts.extend_from_slice(&options);
        let opts = state.new_string(&opts);
        state.push(opts)?;
        (None, target)
    } else {
        let level = check_int(state, arg + 1)?;
        let Some(ci) = get_stack(state, co, level)? else {
            state.push(Value::Nil)?; // level out of range
            return Ok(1);
        };
        let th = state.thread_of(co)?;
        (Some(ci), th.stack[th.frames[ci].func])
    };
    if !options.iter().all(|c| b"SlutnrLf".contains(c)) {
        return Err(state.arg_error(arg + 2, b"invalid option"));
    }
    let has = |c: u8| options.contains(&c);
    let lua = match func {
        Value::LuaFunction(f) => Some(state.heap.get(f)?.data.clone()),
        _ => None,
    };
    let t = state.heap.alloc(Table::new());
    state.push(Value::Table(t))?;
    if has(b'S') {
        match &lua {
            Some(data) => {
                let p = &data.proto;
                set_str(state, t, "source", Some(p.source_name()))?;
                set_str(state, t, "short_src", Some(&chunk_id(p.source_name())))?;
                set_int(state, t, "linedefined", i64::from(p.linedefined))?;
                set_int(state, t, "lastlinedefined", i64::from(p.lastlinedefined))?;
                let what: &[u8] = if p.linedefined == 0 { b"main" } else { b"Lua" };
                set_str(state, t, "what", Some(what))?;
            }
            None => {
                set_str(state, t, "source", Some(b"=[C]"))?;
                set_str(state, t, "short_src", Some(b"[C]"))?;
                set_int(state, t, "linedefined", -1)?;
                set_int(state, t, "lastlinedefined", -1)?;
                set_str(state, t, "what", Some(b"C"))?;
            }
        }
    }
    if has(b'l') {
        let line = ci.and_then(|ci| state.current_line(state.thread_of(co).ok()?, ci));
        set_int(state, t, "currentline", line.map_or(-1, i64::from))?;
    }
    if has(b'u') {
        let (nups, nparams, isvararg) = match (&lua, func) {
            (Some(data), Value::LuaFunction(f)) => (
                state.heap.get(f)?.upvals.len(),
                usize::from(data.proto.numparams),
                data.proto.is_vararg(),
            ),
            (_, Value::RustFunction(f)) => (state.heap.get(f)?.upvalues.len(), 0, true),
            _ => (0, 0, true),
        };
        set_int(state, t, "nups", nups as i64)?;
        set_int(state, t, "nparams", nparams as i64)?;
        set_bool(state, t, "isvararg", isvararg)?;
    }
    if has(b'n') {
        let name = match ci {
            Some(ci) => state.func_name(state.thread_of(co)?, ci),
            None => None,
        };
        match name {
            Some((what, name)) => {
                set_str(state, t, "name", Some(&name))?;
                set_str(state, t, "namewhat", Some(what.as_bytes()))?;
            }
            None => set_str(state, t, "namewhat", Some(b""))?,
        }
    }
    if has(b'r') {
        let th = state.thread_of(co)?;
        let (ftransfer, ntransfer) = match ci {
            Some(ci) if th.frames[ci].status & cist::HOOKED != 0 => {
                (th.hooks.ftransfer, th.hooks.ntransfer)
            }
            _ => (0, 0),
        };
        set_int(state, t, "ftransfer", ftransfer as i64)?;
        set_int(state, t, "ntransfer", ntransfer as i64)?;
    }
    if has(b't') {
        let status = match ci {
            Some(ci) => state.thread_of(co)?.frames[ci].status,
            None => 0,
        };
        set_bool(state, t, "istailcall", status & cist::TAIL != 0)?;
        set_int(state, t, "extraargs", i64::from(status & cist::CCMT))?;
    }
    if has(b'L') {
        if let Some(data) = &lua {
            // `collectvalidlines`: the lines with code; a vararg function's
            // `OP_VARARGPREP` does not count.
            let p = &data.proto;
            let first = usize::from(p.is_vararg());
            let lines = state.heap.alloc(Table::new());
            state.raw_set_str(t, "activelines", Value::Table(lines))?;
            for pc in first..p.lineinfo.len() {
                if let Some(line) = p.line(pc) {
                    state
                        .heap
                        .table_set_int(lines, i64::from(line), Value::Boolean(true))?;
                }
            }
        }
    }
    if has(b'f') {
        state.raw_set_str(t, "func", func)?;
    }
    Ok(1)
}

/// The name and stack slot of local `n` of frame `ci` of `th`
/// (`luaG_findlocal`): an active local variable, `(temporary)` or `(C
/// temporary)` for other slots in use by the frame, and `(vararg)` for a
/// negative `n` in a function with hidden varargs.
fn find_local(state: &State, th: &Thread, ci: usize, n: i32) -> Option<(Vec<u8>, usize)> {
    let frame = th.frames[ci];
    let base = frame.func + 1;
    let mut name = None;
    if let Some(data) = state.lua_data(th, ci) {
        let p = &data.proto;
        if n < 0 {
            // `findvararg`
            if p.flag & crate::compile::proto::PF_VAHID == 0 {
                return None;
            }
            let nextra = i64::from(frame.nextraargs);
            let n = i64::from(n);
            if n < -nextra {
                return None;
            }
            let pos = (frame.func as i64 - nextra - (n + 1)) as usize;
            return Some((b"(vararg)".to_vec(), pos));
        }
        name = local_name(p, n as usize, current_pc(frame.savedpc)).map(<[u8]>::to_vec);
    }
    let name = match name {
        Some(name) => name,
        None => {
            let limit = if ci == th.frames.len() - 1 {
                th.top
            } else {
                th.frames[ci + 1].func
            };
            if n > 0 && limit - base >= n as usize {
                if frame.is_lua() {
                    b"(temporary)".to_vec()
                } else {
                    b"(C temporary)".to_vec()
                }
            } else {
                return None;
            }
        }
    };
    Some((name, base + n as usize - 1))
}

/// `debug.getlocal([thread,] f, local)`: the name and value of local
/// `local` of the function at level `f`, or the name of parameter `local`
/// of the function `f` (`db_getlocal`, `lua_getlocal`).
fn db_getlocal(state: &mut State) -> Result<usize, LuaError> {
    let (co, arg) = get_thread(state);
    let nvar = check_int(state, arg + 2)?;
    let f = state.arg(arg + 1);
    if !state.arg_missing(arg + 1) && is_function(f) {
        // A function argument: the parameters, active at its start.
        let name = match f {
            Value::LuaFunction(f) => {
                let data = state.heap.get(f)?.data.clone();
                usize::try_from(nvar)
                    .ok()
                    .and_then(|n| local_name(&data.proto, n, 0).map(<[u8]>::to_vec))
            }
            _ => None,
        };
        push_opt_str(state, name.as_deref())?;
        return Ok(1);
    }
    let level = check_int(state, arg + 1)?;
    let Some(ci) = get_stack(state, co, level)? else {
        return Err(state.arg_error(arg + 1, b"level out of range"));
    };
    let th = state.thread_of(co)?;
    match find_local(state, th, ci, nvar) {
        Some((name, slot)) => {
            let v = th.stack[slot];
            let name = state.new_string(&name);
            state.push(name)?;
            state.push(v)?;
            Ok(2)
        }
        None => {
            state.push(Value::Nil)?;
            Ok(1)
        }
    }
}

/// `debug.setlocal([thread,] level, local, value)`: assigns `value` to
/// local `local` of the function at `level` and returns its name, or `nil`
/// if there is no such local (`db_setlocal`, `lua_setlocal`).
fn db_setlocal(state: &mut State) -> Result<usize, LuaError> {
    let (co, arg) = get_thread(state);
    let level = check_int(state, arg + 1)?;
    let nvar = check_int(state, arg + 2)?;
    let Some(ci) = get_stack(state, co, level)? else {
        return Err(state.arg_error(arg + 1, b"level out of range"));
    };
    state.check_any(arg + 3)?;
    let v = state.arg(arg + 3);
    let found = find_local(state, state.thread_of(co)?, ci, nvar);
    let name = match found {
        Some((name, slot)) => {
            // A stack slot needs no barrier.
            if co == state.thread_ref {
                state.thread.stack[slot] = v;
            } else {
                state.heap.get_mut(co)?.stack[slot] = v;
            }
            Some(name)
        }
        None => None,
    };
    push_opt_str(state, name.as_deref())?;
    Ok(1)
}

// ----------------------------------------------------------------------
// Upvalues
// ----------------------------------------------------------------------

/// The name of upvalue `n` of function `f` (`aux_upvalue`): `""` for a
/// Rust function, the variable's name for a Lua function, or `None` if
/// there is no upvalue `n`.
fn upvalue_name(state: &State, f: Value, n: i32) -> Result<Option<Vec<u8>>, LuaError> {
    let Ok(i) = usize::try_from(n - 1) else {
        return Ok(None);
    };
    Ok(match f {
        Value::RustFunction(h) => (i < state.heap.get(h)?.upvalues.len()).then(Vec::new),
        Value::LuaFunction(h) => {
            let func = state.heap.get(h)?;
            (i < func.upvals.len()).then(|| {
                match func
                    .data
                    .proto
                    .upvalues
                    .get(i)
                    .and_then(|d| d.name.as_deref())
                {
                    Some(name) => name.to_vec(),
                    None => b"(no name)".to_vec(),
                }
            })
        }
        _ => None,
    })
}

/// `debug.getupvalue(f, up)`: the name and value of upvalue `up` of `f`,
/// or nothing (`db_getupvalue`, `lua_getupvalue`).
fn db_getupvalue(state: &mut State) -> Result<usize, LuaError> {
    let n = check_int(state, 2)?;
    let f = check_function(state, 1)?;
    let Some(name) = upvalue_name(state, f, n)? else {
        return Ok(0);
    };
    let i = (n - 1) as usize;
    let v = match f {
        Value::RustFunction(h) => state.heap.get(h)?.upvalues[i],
        Value::LuaFunction(h) => {
            let uv = state.heap.get(h)?.upvals[i];
            state.upval_get(uv)?
        }
        _ => unreachable!("check_function accepts only functions"),
    };
    let name = state.new_string(&name);
    state.push(name)?;
    state.push(v)?;
    Ok(2)
}

/// `debug.setupvalue(f, up, value)`: assigns `value` to upvalue `up` of
/// `f` and returns its name, or nothing (`db_setupvalue`,
/// `lua_setupvalue`). The store goes through the barrier.
fn db_setupvalue(state: &mut State) -> Result<usize, LuaError> {
    state.check_any(3)?;
    let n = check_int(state, 2)?;
    let f = check_function(state, 1)?;
    let Some(name) = upvalue_name(state, f, n)? else {
        return Ok(0);
    };
    let i = (n - 1) as usize;
    let v = state.arg(3);
    match f {
        Value::RustFunction(h) => {
            state.heap.set_rust_upvalue(h, i + 1, v)?;
        }
        Value::LuaFunction(h) => {
            let uv = state.heap.get(h)?.upvals[i];
            state.upval_set(uv, v)?;
        }
        _ => unreachable!("check_function accepts only functions"),
    }
    let name = state.new_string(&name);
    state.push(name)?;
    Ok(1)
}

/// The identity of upvalue `n` (from 1) of function `f`
/// (`lua_upvalueid`), or `None` if it has none. A Lua function's upvalue
/// is identified by its handle, so functions that share an upvalue get
/// the same identity; a Rust function's upvalue by the function and `n`.
/// The bits keep the two kinds apart, as `tostring` of other objects does
/// (kind 6 and 7 in bits 32 to 35).
fn upvalue_id(state: &State, f: Value, n: i32) -> Result<Option<u64>, LuaError> {
    let Ok(i) = usize::try_from(n - 1) else {
        return Ok(None);
    };
    Ok(match f {
        Value::LuaFunction(h) => state
            .heap
            .get(h)?
            .upvals
            .get(i)
            .map(|uv| (u64::from(uv.generation()) << 36) | (6 << 32) | u64::from(uv.index())),
        Value::RustFunction(h) => (i < state.heap.get(h)?.upvalues.len()).then(|| {
            (u64::from(h.generation()) << 44)
                | ((i as u64 & 0xff) << 36)
                | (7 << 32)
                | u64::from(h.index())
        }),
        _ => None,
    })
}

/// Checks that argument `argf` is a function and `argnup` an upvalue index
/// (`checkupval`): returns the function, the index and its identity. With
/// `must_exist`, a missing upvalue is the error `invalid upvalue index`.
fn check_upval(
    state: &mut State,
    argf: usize,
    argnup: usize,
    must_exist: bool,
) -> Result<(Value, i32, Option<u64>), LuaError> {
    let nup = check_int(state, argnup)?;
    let f = check_function(state, argf)?;
    let id = upvalue_id(state, f, nup)?;
    if must_exist && id.is_none() {
        return Err(state.arg_error(argnup, b"invalid upvalue index"));
    }
    Ok((f, nup, id))
}

/// `debug.upvalueid(f, n)`: a light userdata that identifies upvalue `n`
/// of `f`, or `nil` (`db_upvalueid`).
fn db_upvalueid(state: &mut State) -> Result<usize, LuaError> {
    let (_, _, id) = check_upval(state, 1, 2, false)?;
    state.push(id.map_or(Value::Nil, Value::LightUserdata))?;
    Ok(1)
}

/// `debug.upvaluejoin(f1, n1, f2, n2)`: makes upvalue `n1` of the Lua
/// function `f1` refer to upvalue `n2` of the Lua function `f2`
/// (`db_upvaluejoin`, `lua_upvaluejoin`), with the barrier.
fn db_upvaluejoin(state: &mut State) -> Result<usize, LuaError> {
    let (f1, n1, _) = check_upval(state, 1, 2, true)?;
    let (f2, n2, _) = check_upval(state, 3, 4, true)?;
    let Value::LuaFunction(f1) = f1 else {
        return Err(state.arg_error(1, b"Lua function expected"));
    };
    let Value::LuaFunction(f2) = f2 else {
        return Err(state.arg_error(3, b"Lua function expected"));
    };
    let uv = state.heap.get(f2)?.upvals[(n2 - 1) as usize];
    state.heap.join_upvalue(f1, n1 as usize, uv)?;
    #[cfg(not(feature = "opcode-stats"))]
    state.clear_closure_cache();
    Ok(0)
}

// ----------------------------------------------------------------------
// Hooks
// ----------------------------------------------------------------------

/// The mask for the string mask `smask` and `count` (`makemask`).
fn make_mask(smask: &[u8], count: i32) -> u8 {
    let mut mask = 0;
    if smask.contains(&b'c') {
        mask |= MASKCALL;
    }
    if smask.contains(&b'r') {
        mask |= MASKRET;
    }
    if smask.contains(&b'l') {
        mask |= MASKLINE;
    }
    if count > 0 {
        mask |= MASKCOUNT;
    }
    mask
}

/// The string mask for `mask` (`unmakemask`).
fn unmake_mask(mask: u8) -> Vec<u8> {
    let mut smask = Vec::new();
    if mask & MASKCALL != 0 {
        smask.push(b'c');
    }
    if mask & MASKRET != 0 {
        smask.push(b'r');
    }
    if mask & MASKLINE != 0 {
        smask.push(b'l');
    }
    smask
}

/// `debug.sethook([thread,] hook, mask [, count])`: sets the hook of the
/// thread, or turns it off without arguments (`db_sethook`,
/// `lua_sethook`). The hook functions are in the registry's `_HOOKKEY`
/// table, which has weak keys.
fn db_sethook(state: &mut State) -> Result<usize, LuaError> {
    let (co, arg) = get_thread(state);
    let (func, mask, count) = if state.arg_missing(arg + 1) || state.arg(arg + 1).is_nil() {
        // `lua_settop(L, arg + 1)`: what a return hook sees as the
        // function's stack.
        let top = state.ci().func + arg + 2;
        while state.thread.top < top {
            state.push(Value::Nil)?;
        }
        state.thread.top = top;
        (Value::Nil, 0, 0) // turn off hooks
    } else {
        let smask = state.check_string(arg + 2)?;
        let func = check_function(state, arg + 1)?;
        let count = opt_int(state, arg + 3, 0)?;
        (func, make_mask(&smask, count), count)
    };
    let hooks = match state.raw_get_str(state.registry, HOOKKEY)? {
        Value::Table(t) => t,
        _ => {
            // The table is new: `hooktable.__mode = "k"`, and it is its own
            // metatable.
            let t = state.heap.alloc(Table::new());
            state.raw_set_str(state.registry, HOOKKEY, Value::Table(t))?;
            let k = state.new_string(b"k");
            state.raw_set_str(t, "__mode", k)?;
            state.heap.set_metatable(Value::Table(t), Some(t))?;
            t
        }
    };
    // `luaL_getsubtable` leaves the table on the stack.
    state.push(Value::Table(hooks))?;
    state.table_set(hooks, Value::Thread(co), func)?;
    // `lua_sethook`: no function or no mask turns the hook off.
    let hooked = !func.is_nil() && mask != 0;
    let th = if co == state.thread_ref {
        &mut state.thread
    } else {
        state.heap.get_mut(co)?
    };
    th.hooks.hook = hooked;
    th.hooks.mask = if hooked { mask } else { 0 };
    th.hooks.base_count = count;
    th.hooks.count = count;
    Ok(0)
}

/// `debug.gethook([thread])`: the hook function, mask and count of the
/// thread, or `nil` without a hook (`db_gethook`).
fn db_gethook(state: &mut State) -> Result<usize, LuaError> {
    let (co, _) = get_thread(state);
    let hooks = state.thread_of(co)?.hooks;
    if !hooks.hook {
        state.push(Value::Nil)?; // `luaL_pushfail`
        return Ok(1);
    }
    let f = match state.raw_get_str(state.registry, HOOKKEY)? {
        Value::Table(t) => state.heap.table_get(t, Value::Thread(co))?,
        _ => Value::Nil,
    };
    state.push(f)?;
    let smask = state.new_string(&unmake_mask(hooks.mask));
    state.push(smask)?;
    state.push(Value::Integer(i64::from(hooks.base_count)))?;
    Ok(3)
}

// ----------------------------------------------------------------------
// `debug.debug` and `debug.traceback`
// ----------------------------------------------------------------------

/// `debug.debug()`: an interactive loop that runs each line read (up to
/// 249 bytes, as `fgets` with the reference's buffer) as a chunk, until the
/// end of the input or a line `cont` (`db_debug`). The prompt and the
/// errors go to standard error.
fn db_debug(state: &mut State) -> Result<usize, LuaError> {
    loop {
        state.warn_output.write(b"lua_debug> ");
        let Some(line) = state.debug_input.read_line(250) else {
            return Ok(0);
        };
        if line == b"cont\n" {
            return Ok(0);
        }
        let base = state.thread.top;
        let result = match state.load_buffer(&line, b"=(debug command)", b"bt") {
            Ok(f) => state.protected(|state| {
                state.push(Value::LuaFunction(f))?;
                state.call_noyield(base, 0)
            }),
            Err(msg) => {
                let s = state.new_string(&msg);
                Err(state.runtime_error(s))
            }
        };
        if let Err(e) = result {
            if e.passes_protected() {
                return Err(e);
            }
            let obj = state.error_object(&e);
            state.push(obj)?; // rooted while `__tostring` runs
            let mut msg = Vec::new();
            state.push_tostring(&mut msg, obj)?;
            msg.push(b'\n');
            state.warn_output.write(&msg);
        }
        state.thread.top = state.ci().func + 1; // `lua_settop(L, 0)`
    }
}

/// `debug.traceback([thread,] [message [, level]])`: `message` (if any)
/// and a traceback of the thread from `level` (1 for the running thread,
/// else 0). A `message` that is neither a string nor a number nor `nil`
/// is returned untouched (`db_traceback`, `luaL_traceback`).
fn db_traceback(state: &mut State) -> Result<usize, LuaError> {
    let (co, arg) = get_thread(state);
    let msgv = state.arg(arg + 1);
    let msg = match msgv {
        Value::String(s) => Some(state.string_bytes(s)?),
        v => super::debug::as_number(v).map(|n| {
            let mut buf = Vec::new();
            crate::number::push_number(&mut buf, n);
            buf
        }),
    };
    if msg.is_none() && !msgv.is_nil() {
        state.push(msgv)?; // a non-string message is returned untouched
        return Ok(1);
    }
    let default = if co == state.thread_ref { 1 } else { 0 };
    let level = opt_int(state, arg + 2, default)?;
    // `luaL_addstring` stops at the first `\0`.
    let msg = msg.map(|m| match m.iter().position(|&c| c == 0) {
        Some(end) => m[..end].to_vec(),
        None => m,
    });
    let tb = state.traceback_of(co, msg.as_deref(), i64::from(level))?;
    let tb = state.new_string(&tb);
    state.push(tb)?;
    Ok(1)
}
