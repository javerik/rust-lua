//! The string library (`lstrlib.c`, manual §6.4), as the foundation the
//! children of #11 build on: the string metatable with the arithmetic
//! coercion metamethods, the basic functions, and the registration table
//! of the parts in submodules — patterns ([`pattern`], #47),
//! `string.format` ([`format`], #48), `string.pack` ([`pack`], #49) and
//! `string.dump` ([`dump`], #50).
//!
//! As in the reference, the VM's arithmetic takes numbers only: these
//! metamethods convert numeric strings (`"10" + 1` is 11, `l_strton`), and
//! the metatable's `__index` makes the library functions string methods
//! (`("x"):upper()`).

mod dump;
mod format;
mod pack;
mod pattern;

use alloc::vec::Vec;

use super::{LuaError, State};
use crate::compile::opcodes::TagMethod;
use crate::heap::Gc;
use crate::number::{ArithOp, Number, raw_arith, str_to_num_coerce};
use crate::table::Table;
use crate::value::{LuaString, RustFn, RustFunction, Value};

/// The functions of the library (`strlib`), in the reference order. The
/// children of #11 implement them in their own submodules.
const FUNCS: [(&str, RustFn); 17] = [
    ("byte", byte),
    ("char", char),
    ("dump", dump::dump),
    ("find", pattern::find),
    ("format", format::format),
    ("gmatch", pattern::gmatch),
    ("gsub", pattern::gsub),
    ("len", len),
    ("lower", lower),
    ("match", pattern::match_),
    ("rep", rep),
    ("reverse", reverse),
    ("sub", sub),
    ("upper", upper),
    ("pack", pack::pack),
    ("packsize", pack::packsize),
    ("unpack", pack::unpack),
];

/// The metamethods of the string metatable (`stringmetamethods`); `open`
/// adds `__index` = the library table.
const METAMETHODS: [(TagMethod, RustFn); 8] = [
    (TagMethod::Add, arith_add),
    (TagMethod::Sub, arith_sub),
    (TagMethod::Mul, arith_mul),
    (TagMethod::Mod, arith_mod),
    (TagMethod::Pow, arith_pow),
    (TagMethod::Div, arith_div),
    (TagMethod::IDiv, arith_idiv),
    (TagMethod::Unm, arith_unm),
];

/// Opens the string library (`luaopen_string`, `luaL_requiref`): the
/// `string` table in the globals and `package.loaded`, and the string
/// metatable.
pub(super) fn open(state: &mut State) {
    // Nothing here is a safe point, so the new objects need no roots.
    let lib = state.heap.alloc(Table::with_capacity(0, FUNCS.len()));
    for (name, func) in FUNCS {
        let f = state.heap.alloc(RustFunction::new(func));
        let key = Value::String(state.heap.new_string(name.as_bytes()));
        // A string key and a live table: this cannot fail.
        let _ = state.heap.table_set(lib, key, Value::RustFunction(f));
    }
    createmetatable(state, lib);
    // A string key and a live table: these cannot fail.
    let _ = state.set_global("string", Value::Table(lib));
    let _ = state.set_loaded("string", Value::Table(lib));
}

/// The metatable of every string (`createmetatable`): the arithmetic
/// metamethods and `__index` = the library table, in the string slot of
/// `type_metatables`.
fn createmetatable(state: &mut State, lib: Gc<Table>) {
    let mt = state
        .heap
        .alloc(Table::with_capacity(0, METAMETHODS.len() + 1));
    for (event, func) in METAMETHODS {
        let f = state.heap.alloc(RustFunction::new(func));
        // A metamethod name and a live table: this cannot fail.
        let _ = state.heap.table_set(
            mt,
            Value::String(state.tm_name(event)),
            Value::RustFunction(f),
        );
    }
    let _ = state.heap.table_set(
        mt,
        Value::String(state.tm_name(TagMethod::Index)),
        Value::Table(lib),
    );
    // The string slot of `type_metatables` (`lua_pushliteral(L, "")` and
    // `lua_setmetatable` in the reference).
    state.type_metatables[3] = Some(mt);
}

// ---------------------------------------------------------------------------
// The basic functions
// ---------------------------------------------------------------------------

/// `string.len(s)` (`str_len`): the length of `s` in bytes.
fn len(state: &mut State) -> Result<usize, LuaError> {
    let n = if let Value::String(h) = state.arg(1) {
        state.heap.get(h)?.len()
    } else {
        state.check_string(1)?.len()
    };
    state.push(Value::Integer(n as i64))?;
    Ok(1)
}

/// `string.lower(s)` (`str_lower`): ASCII only, like the C locale.
fn lower(state: &mut State) -> Result<usize, LuaError> {
    let lowered: Vec<u8> = if let Value::String(h) = state.arg(1) {
        let len = state.heap.get(h)?.len();
        state.check_memory(core::mem::size_of::<LuaString>().saturating_add(len))?;
        state
            .heap
            .get(h)?
            .as_bytes()
            .iter()
            .map(u8::to_ascii_lowercase)
            .collect()
    } else {
        let s = state.check_string(1)?;
        state.check_memory(core::mem::size_of::<LuaString>().saturating_add(s.len()))?;
        s.iter().map(u8::to_ascii_lowercase).collect()
    };
    let lowered = state.string_value_owned(lowered);
    state.push(lowered)?;
    Ok(1)
}

/// `string.upper(s)` (`str_upper`): ASCII only, like the C locale.
fn upper(state: &mut State) -> Result<usize, LuaError> {
    let raised: Vec<u8> = if let Value::String(h) = state.arg(1) {
        let len = state.heap.get(h)?.len();
        state.check_memory(core::mem::size_of::<LuaString>().saturating_add(len))?;
        state
            .heap
            .get(h)?
            .as_bytes()
            .iter()
            .map(u8::to_ascii_uppercase)
            .collect()
    } else {
        let s = state.check_string(1)?;
        state.check_memory(core::mem::size_of::<LuaString>().saturating_add(s.len()))?;
        s.iter().map(u8::to_ascii_uppercase).collect()
    };
    let raised = state.string_value_owned(raised);
    state.push(raised)?;
    Ok(1)
}

/// `string.reverse(s)` (`str_reverse`): the bytes of `s` in reverse order.
fn reverse(state: &mut State) -> Result<usize, LuaError> {
    let reversed: Vec<u8> = if let Value::String(h) = state.arg(1) {
        let len = state.heap.get(h)?.len();
        state.check_memory(core::mem::size_of::<LuaString>().saturating_add(len))?;
        state
            .heap
            .get(h)?
            .as_bytes()
            .iter()
            .rev()
            .copied()
            .collect()
    } else {
        let s = state.check_string(1)?;
        state.check_memory(core::mem::size_of::<LuaString>().saturating_add(s.len()))?;
        s.iter().rev().copied().collect()
    };
    let reversed = state.string_value_owned(reversed);
    state.push(reversed)?;
    Ok(1)
}

/// `string.sub(s, i [, j])` (`str_sub`): the bytes from `i` to `j`,
/// both counting from 1 and negative from the end; out-of-range positions
/// clip.
fn sub(state: &mut State) -> Result<usize, LuaError> {
    if let Value::String(h) = state.arg(1) {
        let slen = state.heap.get(h)?.len();
        let start = posrelat(state.check_integer(2)?, slen);
        let end = getendpos(state, 3, -1, slen)?;
        let out_len = if start <= end { end - (start - 1) } else { 0 };
        state.check_memory(core::mem::size_of::<LuaString>().saturating_add(out_len))?;
        let val = if out_len == 0 {
            state.string_value(b"")
        } else if out_len <= crate::value::MAX_SHORT_LEN {
            let mut buf = [0u8; crate::value::MAX_SHORT_LEN];
            buf[..out_len].copy_from_slice(&state.heap.get(h)?.as_bytes()[start - 1..end]);
            state.string_value(&buf[..out_len])
        } else {
            let owned = state.heap.get(h)?.as_bytes()[start - 1..end].to_vec();
            state.string_value_owned(owned)
        };
        state.push(val)?;
        return Ok(1);
    }
    let s = state.check_string(1)?;
    let start = posrelat(state.check_integer(2)?, s.len());
    let end = getendpos(state, 3, -1, s.len())?;
    let sub = if start <= end {
        &s[start - 1..end]
    } else {
        &s[..0]
    };
    state.check_memory(core::mem::size_of::<LuaString>().saturating_add(sub.len()))?;
    let sub = state.string_value(sub);
    state.push(sub)?;
    Ok(1)
}

/// `string.rep(s, n [, sep])` (`str_rep`): `n` copies of `s` separated by
/// `sep`; `n <= 0` is an empty string, and a result that cannot exist is
/// the reference's error.
fn rep(state: &mut State) -> Result<usize, LuaError> {
    let s = state.check_string(1)?;
    let n = state.check_integer(2)?;
    let sep = state.opt_string(3, Some(b""))?.unwrap_or_default();
    let (len, lsep) = (s.len(), sep.len());
    if n <= 0 || (len == 0 && lsep == 0) {
        let empty = state.string_value(b"");
        state.push(empty)?;
        return Ok(1);
    }
    // `MAX_SIZE`, the smallest of `size_t` and `lua_Integer` on this
    // platform: a string that large cannot exist.
    const MAX_SIZE: usize = i64::MAX as usize;
    if len > MAX_SIZE - lsep || (len + lsep) as i64 > MAX_SIZE as i64 / n {
        return Err(state.l_error(b"resulting string too large"));
    }
    let totallen = n as usize * (len + lsep) - lsep;
    // The reference's buffer refuses a result of `MAX_SIZE` bytes or more
    // with the same error (`newbuffsize`).
    if totallen >= MAX_SIZE {
        return Err(state.l_error(b"resulting string too large"));
    }
    state.check_memory(core::mem::size_of::<LuaString>().saturating_add(totallen))?;
    let mut buf = Vec::new();
    // The reference raises a memory error when the allocator refuses the
    // result; do the same instead of aborting the process.
    if buf.try_reserve_exact(totallen).is_err() {
        return Err(state.memory_error());
    }
    for _ in 1..n {
        buf.extend_from_slice(&s);
        buf.extend_from_slice(&sep);
    }
    buf.extend_from_slice(&s);
    let result = state.string_value_owned(buf);
    state.push(result)?;
    Ok(1)
}

/// `string.byte(s [, i [, j]])` (`str_byte`): the byte values of the
/// range as multiple results, no values for an empty one.
fn byte(state: &mut State) -> Result<usize, LuaError> {
    let s = state.check_string(1)?;
    let pi = state.opt_integer(2, 1)?;
    let posi = posrelat(pi, s.len());
    let pose = getendpos(state, 3, pi, s.len())?;
    if posi > pose {
        return Ok(0); // empty interval; return no values
    }
    let n = pose - posi + 1;
    if n >= i32::MAX as usize {
        return Err(state.l_error(b"string slice too long"));
    }
    // `luaL_checkstack(L, n, "string slice too long")`: the stack grows at
    // most to the limit, and a range that cannot fit is the error.
    if state.thread.top + n > state.max_lua_stack {
        return Err(state.l_error(b"stack overflow (string slice too long)"));
    }
    state.check_stack(n)?;
    for i in 0..n {
        state.push(Value::Integer(s[posi + i - 1] as i64))?;
    }
    Ok(n)
}

/// `string.char(...)` (`str_char`): every argument as one byte of the
/// result.
fn char(state: &mut State) -> Result<usize, LuaError> {
    let n = state.arg_count();
    state.check_memory(core::mem::size_of::<LuaString>().saturating_add(n))?;
    if n <= crate::value::MAX_SHORT_LEN {
        let mut buf = [0u8; crate::value::MAX_SHORT_LEN];
        for arg in 1..=n {
            let c = state.check_integer(arg)?;
            if (c as u64) > u8::MAX as u64 {
                return Err(state.arg_error(arg, b"value out of range"));
            }
            buf[arg - 1] = c as u8;
        }
        let result = state.string_value(&buf[..n]);
        state.push(result)?;
        return Ok(1);
    }
    let mut buf = Vec::with_capacity(n);
    for arg in 1..=n {
        let c = state.check_integer(arg)?;
        // Cast to unsigned first, so a negative value is out of range too.
        if (c as u64) > u8::MAX as u64 {
            return Err(state.arg_error(arg, b"value out of range"));
        }
        buf.push(c as u8);
    }
    let result = state.string_value_owned(buf);
    state.push(result)?;
    Ok(1)
}

// ---------------------------------------------------------------------------
// The arithmetic metamethods
// ---------------------------------------------------------------------------

/// The argument as a number (`tonum`): a number passes through, and a
/// string must be a whole numeral (`lua_stringtonumber`, `l_strton`).
fn tonum(state: &mut State, arg: usize) -> Result<Option<Number>, LuaError> {
    Ok(match state.arg(arg) {
        Value::Integer(i) => Some(Number::Int(i)),
        Value::Float(f) => Some(Number::Float(f)),
        Value::String(s) => str_to_num_coerce(state.heap.get(s)?.as_bytes()),
        _ => None,
    })
}

/// The body of the arithmetic metamethods (`arith`): when both operands
/// are numbers or numeric strings, the operation runs; otherwise
/// [`trymt`] looks at the second operand's own metamethod.
fn arith(state: &mut State, op: ArithOp, event: TagMethod) -> Result<usize, LuaError> {
    match (tonum(state, 1)?, tonum(state, 2)?) {
        (Some(a), Some(b)) => {
            let result = raw_arith(op, a, b).map_err(|e| state.arith_error(e))?;
            state.push(match result {
                Number::Int(i) => Value::Integer(i),
                Number::Float(f) => Value::Float(f),
            })?;
            Ok(1)
        }
        _ => trymt(state, event),
    }
}

/// The end of an arithmetic metamethod whose operands did not convert
/// (`trymt`): the second operand would have to have the metamethod. A
/// string never does — that would be this very function again — so the
/// other operand's metamethod runs with the original arguments, or the
/// reference's error is raised.
fn trymt(state: &mut State, event: TagMethod) -> Result<usize, LuaError> {
    let a = state.arg(1);
    let b = state.arg(2);
    let tm = if matches!(b, Value::String(_)) {
        None
    } else {
        state.get_metafield(b, op_names(event).0)?
    };
    match tm {
        Some(tm) => {
            let result = state.call_tm(tm, &[a, b], true)?;
            state.push(result)?;
            Ok(1)
        }
        None => {
            let (_, name) = op_names(event);
            let mut msg = b"attempt to ".to_vec();
            msg.extend_from_slice(name.as_bytes());
            msg.extend_from_slice(b" a '");
            msg.extend_from_slice(a.type_name().as_bytes());
            msg.extend_from_slice(b"' with a '");
            msg.extend_from_slice(b.type_name().as_bytes());
            msg.push(b'\'');
            Err(state.l_error(&msg))
        }
    }
}

/// The metamethod name (`mtname`) and the operation name for the error
/// messages (`mtname + 2`).
fn op_names(event: TagMethod) -> (&'static str, &'static str) {
    match event {
        TagMethod::Add => ("__add", "add"),
        TagMethod::Sub => ("__sub", "sub"),
        TagMethod::Mul => ("__mul", "mul"),
        TagMethod::Mod => ("__mod", "mod"),
        TagMethod::Pow => ("__pow", "pow"),
        TagMethod::Div => ("__div", "div"),
        TagMethod::IDiv => ("__idiv", "idiv"),
        TagMethod::Unm => ("__unm", "unm"),
        _ => unreachable!("{event:?} is not a string arithmetic metamethod"),
    }
}

fn arith_add(state: &mut State) -> Result<usize, LuaError> {
    arith(state, ArithOp::Add, TagMethod::Add)
}

fn arith_sub(state: &mut State) -> Result<usize, LuaError> {
    arith(state, ArithOp::Sub, TagMethod::Sub)
}

fn arith_mul(state: &mut State) -> Result<usize, LuaError> {
    arith(state, ArithOp::Mul, TagMethod::Mul)
}

fn arith_mod(state: &mut State) -> Result<usize, LuaError> {
    arith(state, ArithOp::Mod, TagMethod::Mod)
}

fn arith_pow(state: &mut State) -> Result<usize, LuaError> {
    arith(state, ArithOp::Pow, TagMethod::Pow)
}

fn arith_div(state: &mut State) -> Result<usize, LuaError> {
    arith(state, ArithOp::Div, TagMethod::Div)
}

fn arith_idiv(state: &mut State) -> Result<usize, LuaError> {
    arith(state, ArithOp::IDiv, TagMethod::IDiv)
}

fn arith_unm(state: &mut State) -> Result<usize, LuaError> {
    arith(state, ArithOp::Unm, TagMethod::Unm)
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// A relative initial string position (`posrelatI`): 0 means 1, a negative
/// position counts back from the end, and one before the start clips to 1.
/// The length of any string fits in a `lua_Integer`, so the arithmetic
/// cannot overflow.
fn posrelat(pos: i64, len: usize) -> usize {
    if pos > 0 {
        pos as usize
    } else if pos == 0 || pos < -(len as i64) {
        1 // 0 means 1, and a position before the start clips to 1
    } else {
        (len as i64 + pos + 1) as usize
    }
}

/// An optional ending string position from argument `arg` with default
/// `def` (`getendpos`): a negative position counts back from the end, and
/// an end outside the string clips to `[0, len]`.
fn getendpos(state: &mut State, arg: usize, def: i64, len: usize) -> Result<usize, LuaError> {
    let pos = state.opt_integer(arg, def)?;
    Ok(if pos > len as i64 {
        len
    } else if pos >= 0 {
        pos as usize
    } else if pos < -(len as i64) {
        0
    } else {
        (len as i64 + pos + 1) as usize
    })
}
