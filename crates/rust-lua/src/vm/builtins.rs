//! The base-library primitives that the VM itself needs before the rest of
//! the base library exists (`lbaselib.c`): `print`, `assert`, `pcall`,
//! `xpcall` and `error`; with the parts of `lauxlib.c` they need for their
//! errors. [`baselib`](super::baselib) registers them with the rest of the
//! base library (#10).

use alloc::vec::Vec;

use super::debug::{as_number, to_integer_ns};
use super::{LuaError, State};
use crate::number::{Number, push_integer, str_to_num_coerce};
use crate::value::{Continuation, KStatus, Value, cist};

impl State {
    /// Inserts `v` at stack slot `pos`, moving the values from there up
    /// (`lua_insert`).
    pub(super) fn insert(&mut self, pos: usize, v: Value) -> Result<(), LuaError> {
        self.push(v)?;
        let top = self.thread.top;
        self.thread.stack[pos..top].rotate_right(1);
        Ok(())
    }

    // ------------------------------------------------------------------
    // The error parts of `lauxlib.c`
    // ------------------------------------------------------------------

    /// Raises `msg` as an error with the position of the function that
    /// called the running one (`luaL_error`).
    pub(crate) fn l_error(&mut self, msg: &[u8]) -> LuaError {
        let mut text = self.where_(1);
        text.extend_from_slice(msg);
        let s = self.heap.new_string(&text);
        self.error_msg(Value::String(s))
    }

    /// An error in argument `arg` of the running Rust function
    /// (`luaL_argerror`): `bad argument #<arg> to '<name>' (<extramsg>)`.
    /// Arguments added by `__call` metamethods are `extra argument`s, and
    /// for a method call the `self` argument does not count.
    pub(crate) fn arg_error(&mut self, arg: usize, extramsg: &[u8]) -> LuaError {
        let Some(ci) = self.level_frame(0) else {
            let mut msg = b"bad argument #".to_vec();
            push_integer(&mut msg, arg as i64);
            msg.extend_from_slice(b" (");
            msg.extend_from_slice(extramsg);
            msg.push(b')');
            return self.l_error(&msg);
        };
        let name = self.func_name(&self.thread, ci);
        let extra_args = (self.thread.frames[ci].status & cist::CCMT) as usize;
        let mut arg = arg as i64;
        let argword: &[u8] = if arg as usize <= extra_args {
            b"extra argument"
        } else {
            arg -= extra_args as i64;
            if let Some(("method", fname)) = &name {
                arg -= 1; // do not count `self`
                if arg == 0 {
                    let mut msg = b"calling '".to_vec();
                    msg.extend_from_slice(fname);
                    msg.extend_from_slice(b"' on bad self (");
                    msg.extend_from_slice(extramsg);
                    msg.push(b')');
                    return self.l_error(&msg);
                }
            }
            b"argument"
        };
        let fname = match name {
            Some((_, fname)) => fname,
            None => {
                let f = self.thread.stack[self.thread.frames[ci].func];
                match self.global_func_name(f) {
                    Ok(Some(fname)) => fname,
                    Ok(None) => b"?".to_vec(),
                    Err(e) => return e,
                }
            }
        };
        let mut msg = b"bad ".to_vec();
        msg.extend_from_slice(argword);
        msg.extend_from_slice(b" #");
        push_integer(&mut msg, arg);
        msg.extend_from_slice(b" to '");
        msg.extend_from_slice(&fname);
        msg.extend_from_slice(b"' (");
        msg.extend_from_slice(extramsg);
        msg.push(b')');
        self.l_error(&msg)
    }

    /// Argument `arg` has the wrong type: `<tname> expected, got <type>`
    /// (`luaL_typeerror`).
    pub(crate) fn type_error(&mut self, arg: usize, tname: &str) -> LuaError {
        let mut msg = tname.as_bytes().to_vec();
        msg.extend_from_slice(b" expected, got ");
        if arg > self.arg_count() {
            msg.extend_from_slice(b"no value");
        } else {
            let v = self.arg(arg);
            if matches!(v, Value::LightUserdata(_)) {
                // `luaL_typeerror` names light userdata specially; `type`
                // and `luaL_typename` still say `userdata`.
                msg.extend_from_slice(b"light userdata");
            } else {
                msg.extend_from_slice(&self.obj_type_name(v));
            }
        }
        self.arg_error(arg, &msg)
    }

    /// Argument `arg` as an integer, `default` if it is absent or `nil`
    /// (`luaL_optinteger`, `luaL_checkinteger`). Floats with an integer
    /// value and numeric strings are converted.
    pub(crate) fn opt_integer(&mut self, arg: usize, default: i64) -> Result<i64, LuaError> {
        let v = self.arg(arg);
        if v.is_nil() {
            return Ok(default);
        }
        let n = match v {
            Value::String(s) => str_to_num_coerce(self.heap.get(s)?.as_bytes()),
            _ => as_number(v),
        };
        let Some(n) = n else {
            return Err(self.type_error(arg, "number"));
        };
        let i = match n {
            Number::Int(i) => Some(i),
            Number::Float(f) => to_integer_ns(Value::Float(f)),
        };
        i.ok_or_else(|| self.arg_error(arg, b"number has no integer representation"))
    }
}

/// Whether `v` is a function (`lua_type` is `LUA_TFUNCTION`).
pub(super) fn is_function(v: Value) -> bool {
    matches!(v, Value::LuaFunction(_) | Value::RustFunction(_))
}

/// `pcall(f, ...)`: calls `f` with the arguments in protected mode and
/// returns `true` and its results, or `false` and the error object
/// (`luaB_pcall`). The call can yield (#8).
pub(super) fn pcall(state: &mut State) -> Result<usize, LuaError> {
    if state.arg_count() == 0 {
        return Err(state.arg_error(1, b"value expected")); // `luaL_checkany`
    }
    let func = state.ci().func;
    state.insert(func + 1, Value::Boolean(true))?; // the first result if no errors
    let k = Continuation {
        func: finish_pcall,
        ctx: 0,
    };
    let status = state.pcall_k(func + 2, -1, 0, Some(k))?;
    finish_pcall(state, status, 0)
}

/// `xpcall(f, msgh, ...)`: like `pcall`, with `msgh` as the message
/// handler, which gets the error object at the point of the error and
/// returns the one `xpcall` returns (`luaB_xpcall`).
pub(super) fn xpcall(state: &mut State) -> Result<usize, LuaError> {
    let n = state.arg_count();
    if !is_function(state.arg(2)) {
        return Err(state.type_error(2, "function"));
    }
    let func = state.ci().func;
    // `f, msgh, args` becomes `f, msgh, true, f, args`.
    state.push(Value::Boolean(true))?;
    state.push(state.arg(1))?;
    let top = state.thread.top;
    state.thread.stack[func + 3..top].rotate_right(2);
    debug_assert_eq!(top - (func + 5), n.saturating_sub(2));
    let k = Continuation {
        func: finish_pcall,
        ctx: 2,
    };
    let status = state.pcall_k(func + 4, -1, func + 2, Some(k))?;
    finish_pcall(state, status, 2)
}

/// The end of `pcall` and `xpcall`, also their continuation
/// (`finishpcall`): `false` and the error object after an error, else
/// the values above the first `extra` ones (`true` and the results).
fn finish_pcall(state: &mut State, status: KStatus, extra: usize) -> Result<usize, LuaError> {
    if let KStatus::Error(_) = status {
        let msg = state.thread.stack[state.thread.top - 1];
        state.push(Value::Boolean(false))?;
        state.push(msg)?;
        Ok(2)
    } else {
        Ok(state.arg_count() - extra)
    }
}

/// `error(message [, level])`: raises `message` as the error object. A
/// string message gets the position of the function `level` levels up
/// the call stack (default 1, the function that called `error`; 0 adds
/// none) (`luaB_error`).
pub(super) fn error(state: &mut State) -> Result<usize, LuaError> {
    let level = state.opt_integer(2, 1)?;
    let mut v = state.arg(1);
    if let Value::String(s) = v {
        if level > 0 {
            let mut text = state.where_(usize::try_from(level).unwrap_or(usize::MAX));
            text.extend_from_slice(state.heap.get(s)?.as_bytes());
            v = Value::String(state.heap.new_string(&text));
        }
    }
    Err(state.error_msg(v))
}

/// `print(...)`: writes the arguments, converted like `tostring`, separated
/// by tabs and followed by a newline (`luaB_print`).
pub(super) fn print(state: &mut State) -> Result<usize, LuaError> {
    let n = state.arg_count();
    let mut line = Vec::new();
    for i in 1..=n {
        if i > 1 {
            line.push(b'\t');
        }
        let v = state.arg(i);
        state.push_tostring(&mut line, v)?;
    }
    line.push(b'\n');
    state.output.write(&line);
    state.output.flush();
    Ok(0)
}

/// `assert(v [, message])`: if `v` is false, raises `message` (default
/// `assertion failed!`) like `error` at level 1, so a string gets the
/// caller's position; else returns the arguments (`luaB_assert`).
pub(super) fn assert(state: &mut State) -> Result<usize, LuaError> {
    if !super::execute::is_false(state.arg(1)) {
        return Ok(state.arg_count()); // the arguments are the results
    }
    state.check_any(1)?; // there must be a condition
    let msg = if state.arg_count() >= 2 {
        state.arg(2)
    } else {
        Value::String(state.heap.new_string(b"assertion failed!"))
    };
    let Value::String(s) = msg else {
        return Err(state.error_msg(msg));
    };
    let mut text = state.where_(1);
    text.extend_from_slice(state.heap.get(s)?.as_bytes());
    let s = state.heap.new_string(&text);
    Err(state.error_msg(Value::String(s)))
}
