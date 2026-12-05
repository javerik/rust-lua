//! `string.format`: `str_format`, `getformat`, `checkformat`, `addliteral`
//! and `addquoted` of `lstrlib.c`. Numeric printf operations use core only.

use alloc::vec::Vec;

use super::{LuaError, State};
use crate::number::{
    Number, PrintfOptions, push_integer, push_printf_float, push_printf_integer, str_to_num_coerce,
};
use crate::value::{LuaString, Value};

/// `string.format(formatstring, ...)` (`str_format`). Arguments stay on
/// the VM stack across `luaL_tolstring` calls; the output owns only bytes,
/// so metamethod calls and collections cannot invalidate the buffer.
pub(super) fn format(state: &mut State) -> Result<usize, LuaError> {
    // Keep short format strings on the stack to avoid a per-call Vec allocation.
    let mut src_stack = [0u8; 64];
    let src_owned: Vec<u8>;
    let source: &[u8] = if let Value::String(h) = state.arg(1) {
        let bytes = state.heap.get(h)?.as_bytes();
        if bytes.len() <= src_stack.len() {
            let len = bytes.len();
            src_stack[..len].copy_from_slice(bytes);
            &src_stack[..len]
        } else {
            src_owned = bytes.to_vec();
            &src_owned
        }
    } else {
        src_owned = state.check_string(1)?;
        &src_owned
    };
    let mut out = Vec::with_capacity(source.len().saturating_add(32));
    let mut pos = 0;
    let mut arg = 1;
    while pos < source.len() {
        if source[pos] != b'%' {
            out.push(source[pos]);
            pos += 1;
            continue;
        }
        pos += 1;
        if source.get(pos) == Some(&b'%') {
            out.push(b'%');
            pos += 1;
            continue;
        }
        arg += 1;
        if state.arg_missing(arg) {
            return Err(state.arg_error(arg, b"no value"));
        }
        let (form_buf, form_len, next) = getformat(state, source, pos)?;
        pos = next;
        format_item(state, &mut out, &form_buf[..form_len], arg)?;
        state.check_memory(core::mem::size_of::<LuaString>().saturating_add(out.len()))?;
    }
    state.check_memory(core::mem::size_of::<LuaString>().saturating_add(out.len()))?;
    let result = state.string_value_owned(out);
    state.push(result)?;
    Ok(1)
}

/// `getformat`: separate from the re-entrant path to keep debug-build
/// Rust frames small even at `LUAI_MAXCCALLS`.
fn getformat(
    state: &mut State,
    source: &[u8],
    mut pos: usize,
) -> Result<([u8; 24], usize, usize), LuaError> {
    let start = pos;
    while source
        .get(pos)
        .is_some_and(|b| b"-+#0 123456789.".contains(b))
    {
        pos += 1;
    }
    // `getformat`: the span plus its final conversion must be < 22.
    let span = pos - start;
    if span + 1 >= 22 {
        return Err(state.l_error(b"invalid format (too long)"));
    }
    let conv = source.get(pos).copied().unwrap_or(0);
    let mut form = [0u8; 24];
    form[0] = b'%';
    form[1..1 + span].copy_from_slice(&source[start..pos]);
    let mut len = 1 + span;
    if conv != 0 {
        form[len] = conv;
        len += 1;
    }
    Ok((form, len, pos + 1))
}

/// Dispatch re-entrant conversions without keeping the numeric formatter's
/// larger debug-build frame alive across calls to Lua.
fn format_item(
    state: &mut State,
    out: &mut Vec<u8>,
    form: &[u8],
    arg: usize,
) -> Result<(), LuaError> {
    match form.last().copied().unwrap_or(0) {
        b'q' => {
            if form.len() != 2 {
                return Err(state.l_error(b"specifier '%q' cannot have modifiers"));
            }
            addliteral(state, out, arg)
        }
        b's' => format_string(state, out, form, arg),
        _ => format_nonreentrant(state, out, form, arg),
    }
}

fn format_nonreentrant(
    state: &mut State,
    out: &mut Vec<u8>,
    form: &[u8],
    arg: usize,
) -> Result<(), LuaError> {
    let conv = form.last().copied().unwrap_or(0);
    match conv {
        b'c' => {
            let opt = checkformat(state, form, b"-", false)?;
            let c = state.check_integer(arg)? as u8;
            opt.push_field(out, &[c], 0);
        }
        b'd' | b'i' | b'u' | b'o' | b'x' | b'X' => {
            let n = state.check_integer(arg)?;
            let flags: &[u8] = match conv {
                b'd' | b'i' => b"-+0 ",
                b'u' => b"-0",
                _ => b"-#0",
            };
            let opt = checkformat(state, form, flags, true)?;
            push_printf_integer(out, n, conv, opt);
        }
        b'a' | b'A' => {
            let opt = checkformat(state, form, b"-+#0 ", true)?;
            let n = check_number(state, arg)?;
            push_printf_float(out, n, conv, opt);
        }
        b'e' | b'E' | b'f' | b'g' | b'G' => {
            let n = check_number(state, arg)?;
            let opt = checkformat(state, form, b"-+#0 ", true)?;
            push_printf_float(out, n, conv, opt);
        }
        b'p' => {
            let opt = checkformat(state, form, b"-", false)?;
            let field = pointer(state.arg(arg));
            opt.push_field(out, &field, 0);
        }
        _ => {
            let mut msg = b"invalid conversion '".to_vec();
            msg.extend_from_slice(form);
            msg.extend_from_slice(b"' to 'format'");
            return Err(state.l_error(&msg));
        }
    }
    Ok(())
}

fn format_string(
    state: &mut State,
    out: &mut Vec<u8>,
    form: &[u8],
    arg: usize,
) -> Result<(), LuaError> {
    let val = state.arg(arg);
    if form.len() == 2 {
        state.push_tostring(out, val)?;
        return Ok(());
    }
    let mut field = Vec::new();
    state.push_tostring(&mut field, val)?;
    if field.contains(&0) {
        return Err(state.arg_error(arg, b"string contains zeros"));
    }
    let opt = checkformat(state, form, b"-", true)?;
    if let Some(precision) = opt.precision {
        field.truncate(precision);
    }
    opt.push_field(out, &field, 0);
    Ok(())
}

/// `checkformat` and `get2digits`: flags may repeat, width cannot start
/// with zero, and width/precision each have at most two digits.
fn checkformat(
    state: &mut State,
    form: &[u8],
    flags: &[u8],
    precision: bool,
) -> Result<PrintfOptions, LuaError> {
    let mut opt = PrintfOptions::default();
    let mut pos = 1;
    while form.get(pos).is_some_and(|b| flags.contains(b)) {
        match form[pos] {
            b'-' => opt.left = true,
            b'+' => opt.plus = true,
            b' ' => opt.space = true,
            b'#' => opt.alternate = true,
            b'0' => opt.zero = true,
            _ => unreachable!("known flags"),
        }
        pos += 1;
    }
    if form.get(pos) != Some(&b'0') {
        opt.width = get2digits(form, &mut pos);
        if precision && form.get(pos) == Some(&b'.') {
            pos += 1;
            opt.precision = Some(get2digits(form, &mut pos));
        }
    }
    if pos != form.len() - 1 || !form[pos].is_ascii_alphabetic() {
        let mut msg = b"invalid conversion specification: '".to_vec();
        msg.extend_from_slice(form);
        msg.push(b'\'');
        return Err(state.l_error(&msg));
    }
    Ok(opt)
}

fn get2digits(form: &[u8], pos: &mut usize) -> usize {
    let mut result = 0;
    for _ in 0..2 {
        let Some(&digit) = form.get(*pos).filter(|b| b.is_ascii_digit()) else {
            break;
        };
        result = result * 10 + usize::from(digit - b'0');
        *pos += 1;
    }
    result
}

/// `luaL_checknumber` (numeric strings also convert).
fn check_number(state: &mut State, arg: usize) -> Result<f64, LuaError> {
    let n = match state.arg(arg) {
        Value::Integer(i) => Some(Number::Int(i)),
        Value::Float(f) => Some(Number::Float(f)),
        Value::String(s) => str_to_num_coerce(state.heap.get(s)?.as_bytes()),
        _ => None,
    };
    match n {
        Some(Number::Int(i)) => Ok(i as f64),
        Some(Number::Float(f)) => Ok(f),
        None => Err(state.type_error(arg, "number")),
    }
}

/// `addliteral` / `quotefloat`: serialize only values with literal forms.
fn addliteral(state: &mut State, out: &mut Vec<u8>, arg: usize) -> Result<(), LuaError> {
    match state.arg(arg) {
        Value::String(s) => addquoted(out, state.heap.get(s)?.as_bytes()),
        Value::Integer(i64::MIN) => out.extend_from_slice(b"0x8000000000000000"),
        Value::Integer(i) => push_integer(out, i),
        Value::Float(f) if f.is_nan() => out.extend_from_slice(b"(0/0)"),
        Value::Float(f) if f == f64::INFINITY => out.extend_from_slice(b"1e9999"),
        Value::Float(f) if f == f64::NEG_INFINITY => out.extend_from_slice(b"-1e9999"),
        Value::Float(f) => push_printf_float(out, f, b'a', PrintfOptions::default()),
        // `addliteral` uses luaL_tolstring even for nil and booleans.
        v @ (Value::Nil | Value::Boolean(_)) => state.push_tostring(out, v)?,
        _ => return Err(state.arg_error(arg, b"value has no literal form")),
    }
    Ok(())
}

/// `addquoted`: escape control bytes in the C locale. A decimal escape
/// needs three digits only when the following source byte is a digit.
fn addquoted(out: &mut Vec<u8>, s: &[u8]) {
    out.push(b'"');
    for (i, &c) in s.iter().enumerate() {
        if matches!(c, b'"' | b'\\' | b'\n') {
            out.extend_from_slice(&[b'\\', c]);
        } else if c.is_ascii_control() {
            out.push(b'\\');
            if s.get(i + 1).is_some_and(u8::is_ascii_digit) {
                out.push(b'0' + c / 100);
                out.push(b'0' + c / 10 % 10);
                out.push(b'0' + c % 10);
            } else {
                push_integer(out, i64::from(c));
            }
        } else {
            out.push(c);
        }
    }
    out.push(b'"');
}

/// `lua_topointer` for `%p`: use the same handle identities as
/// `luaL_tolstring`, not Rust addresses (the VM owns movable arenas).
fn pointer(v: Value) -> Vec<u8> {
    let (index, generation, kind) = match v {
        Value::Table(h) => (h.index(), h.generation(), 1),
        Value::LuaFunction(h) => (h.index(), h.generation(), 2),
        Value::RustFunction(h) => (h.index(), h.generation(), 3),
        Value::Userdata(h) => (h.index(), h.generation(), 4),
        Value::Thread(h) => (h.index(), h.generation(), 5),
        Value::String(h) => (h.index(), h.generation(), 6),
        Value::LightUserdata(0) => return b"(null)".to_vec(),
        Value::LightUserdata(id) => return alloc::format!("0x{id:014x}").into_bytes(),
        _ => return b"(null)".to_vec(),
    };
    let id = (u64::from(generation) << 36) | (kind << 32) | u64::from(index);
    alloc::format!("0x{id:014x}").into_bytes()
}
