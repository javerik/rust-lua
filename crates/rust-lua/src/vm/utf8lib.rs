//! The `utf8` library (`lutf8lib.c`, manual §6.5): `char`, `charpattern`,
//! `codes`, `codepoint`, `len` and `offset`.
//!
//! Like the reference, the functions accept the original UTF-8 of up to
//! six bytes (code points up to `0x7FFFFFFF`) when their `lax` argument is
//! true; otherwise code points above `0x10FFFF` and surrogates are
//! invalid. The reference reads past the end of a string into its
//! terminating `\0`; [`at`] gives the same `0` for any position past the
//! end.

use alloc::vec::Vec;

use super::lauxlib::truthy;
use super::{LuaError, State};
use crate::utf8::push_utf8;
use crate::value::{RustFn, Value};

/// The largest code point of Unicode (`MAXUNICODE`).
const MAXUNICODE: u32 = 0x10FFFF;

/// The largest code point of the original UTF-8 (`MAXUTF`).
const MAXUTF: u32 = 0x7FFF_FFFF;

/// The error for an invalid byte sequence (`MSGInvalid`).
const MSG_INVALID: &[u8] = b"invalid UTF-8 code";

/// The pattern that matches one UTF-8 character (`UTF8PATT`).
const UTF8PATT: &[u8] = b"[\0-\x7F\xC2-\xFD][\x80-\xBF]*";

/// The functions of the library (`funcs`), in the reference order; the
/// placeholder `charpattern` is set by [`open`].
const FUNCS: [(&str, RustFn); 5] = [
    ("offset", byteoffset),
    ("codepoint", codepoint),
    ("char", utfchar),
    ("len", utflen),
    ("codes", iter_codes),
];

/// Opens the `utf8` library (`luaopen_utf8`, `luaL_requiref`).
pub(super) fn open(state: &mut State) {
    // Nothing here is a safe point, so the new objects need no roots. A
    // live table and string keys: none of this can fail.
    let Ok(lib) = state.new_lib_table(&FUNCS) else {
        return;
    };
    let pattern = state.string_value(UTF8PATT);
    let _ = state.raw_set_str(lib, "charpattern", pattern);
    let _ = state.set_global("utf8", Value::Table(lib));
    let _ = state.set_loaded("utf8", Value::Table(lib));
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// The byte at `i`, or the terminating `0` past the end.
fn at(s: &[u8], i: usize) -> u8 {
    s.get(i).copied().unwrap_or(0)
}

/// Whether `c` is a continuation byte (`iscont`).
fn iscont(c: u8) -> bool {
    c & 0xC0 == 0x80
}

/// A relative string position (`u_posrelat`): a negative position counts
/// back from the end, and one before the start is 0.
fn u_posrelat(pos: i64, len: usize) -> i64 {
    if pos >= 0 {
        pos
    } else if (pos as u64).wrapping_neg() > len as u64 {
        0
    } else {
        len as i64 + pos + 1
    }
}

/// Decodes the UTF-8 sequence at `s[i..]` (`utf8_decode`): the code point
/// and the position after the sequence, or `None` for an invalid one (an
/// overlong form, a missing continuation byte, and with `strict` a code
/// point above [`MAXUNICODE`] or a surrogate).
fn utf8_decode(s: &[u8], i: usize, strict: bool) -> Option<(u32, usize)> {
    // The smallest value of each sequence length, to reject overlong
    // forms; the first entry rejects a lone non-ASCII byte.
    const LIMITS: [u32; 6] = [!0, 0x80, 0x800, 0x10000, 0x200000, 0x4000000];
    let mut c = u32::from(at(s, i));
    let mut res: u32 = 0;
    let mut count = 0;
    if c < 0x80 {
        res = c; // ASCII
    } else if c >= 0xFE {
        return None; // would need six or more continuation bytes
    } else {
        while c & 0x40 != 0 {
            // It needs another continuation byte.
            count += 1;
            let cc = at(s, i + count);
            if !iscont(cc) {
                return None;
            }
            res = (res << 6) | u32::from(cc & 0x3F);
            c <<= 1;
        }
        res |= (c & 0x7F) << (count * 5); // the first byte
        if res > MAXUTF || res < LIMITS[count] {
            return None;
        }
    }
    if strict && (res > MAXUNICODE || (0xD800..=0xDFFF).contains(&res)) {
        return None; // too large, or a surrogate
    }
    Some((res, i + count + 1))
}

// ---------------------------------------------------------------------------
// The functions
// ---------------------------------------------------------------------------

/// `utf8.len(s [, i [, j [, lax]]])` (`utflen`): the number of characters
/// that start between `i` and `j`, or `fail` and the position of the first
/// invalid byte.
fn utflen(state: &mut State) -> Result<usize, LuaError> {
    let s = state.check_string(1)?;
    let len = s.len() as i64;
    let mut posi = u_posrelat(state.opt_integer(2, 1)?, s.len());
    let mut posj = u_posrelat(state.opt_integer(3, -1)?, s.len());
    let lax = truthy(state.arg(4));
    if !(1 <= posi && {
        posi -= 1;
        posi <= len
    }) {
        return Err(state.arg_error(2, b"initial position out of bounds"));
    }
    posj -= 1;
    if posj >= len {
        return Err(state.arg_error(3, b"final position out of bounds"));
    }
    let mut n = 0;
    while posi <= posj {
        match utf8_decode(&s, posi as usize, !lax) {
            Some((_, next)) => posi = next as i64,
            None => {
                // `fail` and the current position.
                state.push(Value::Nil)?;
                state.push(Value::Integer(posi + 1))?;
                return Ok(2);
            }
        }
        n += 1;
    }
    state.push(Value::Integer(n))?;
    Ok(1)
}

/// `utf8.codepoint(s [, i [, j [, lax]]])` (`codepoint`): the code points
/// of the characters that start between `i` and `j`.
fn codepoint(state: &mut State) -> Result<usize, LuaError> {
    let s = state.check_string(1)?;
    let len = s.len();
    let posi = u_posrelat(state.opt_integer(2, 1)?, len);
    let pose = u_posrelat(state.opt_integer(3, posi)?, len);
    let lax = truthy(state.arg(4));
    if posi < 1 {
        return Err(state.arg_error(2, b"out of bounds"));
    }
    if pose > len as i64 {
        return Err(state.arg_error(3, b"out of bounds"));
    }
    if posi > pose {
        return Ok(0); // empty interval; no values
    }
    if pose - posi >= i64::from(i32::MAX) {
        return Err(state.l_error(b"string slice too long"));
    }
    // An upper bound for the number of results (`luaL_checkstack`).
    let n = (pose - posi) as usize + 1;
    if state.thread.top + n > state.max_lua_stack {
        return Err(state.l_error(b"stack overflow (string slice too long)"));
    }
    state.check_stack(n)?;
    let mut count = 0;
    let end = pose as usize;
    let mut i = posi as usize - 1;
    while i < end {
        let Some((code, next)) = utf8_decode(&s, i, !lax) else {
            return Err(state.l_error(MSG_INVALID));
        };
        state.push(Value::Integer(i64::from(code)))?;
        count += 1;
        i = next;
    }
    Ok(count)
}

/// Appends argument `arg` as a UTF-8 sequence (`pushutfchar`).
fn pushutfchar(state: &mut State, buf: &mut Vec<u8>, arg: usize) -> Result<(), LuaError> {
    let code = state.check_integer(arg)? as u64;
    if code > u64::from(MAXUTF) {
        return Err(state.arg_error(arg, b"value out of range"));
    }
    push_utf8(buf, code as u32);
    Ok(())
}

/// `utf8.char(...)` (`utfchar`): the arguments as UTF-8 sequences, joined.
fn utfchar(state: &mut State) -> Result<usize, LuaError> {
    let mut buf = Vec::new();
    for arg in 1..=state.arg_count() {
        pushutfchar(state, &mut buf, arg)?;
    }
    let s = state.string_value(&buf);
    state.push(s)?;
    Ok(1)
}

/// `utf8.offset(s, n [, i])` (`byteoffset`): where the `n`-th character
/// counting from position `i` starts and ends; `n` 0 is the character that
/// contains `i`.
fn byteoffset(state: &mut State) -> Result<usize, LuaError> {
    let s = state.check_string(1)?;
    let len = s.len() as i64;
    let mut n = state.check_integer(2)?;
    let default = if n >= 0 { 1 } else { len + 1 };
    let mut posi = u_posrelat(state.opt_integer(3, default)?, s.len());
    if !(1 <= posi && {
        posi -= 1;
        posi <= len
    }) {
        return Err(state.arg_error(3, b"position out of bounds"));
    }
    let cont = |p: i64| iscont(at(&s, p as usize));
    if n == 0 {
        // Find the start of the current byte sequence.
        while posi > 0 && cont(posi) {
            posi -= 1;
        }
    } else {
        if cont(posi) {
            return Err(state.l_error(b"initial position is a continuation byte"));
        }
        if n < 0 {
            while n < 0 && posi > 0 {
                // Move back to the start of the previous character.
                loop {
                    posi -= 1;
                    if !(posi > 0 && cont(posi)) {
                        break;
                    }
                }
                n += 1;
            }
        } else {
            n -= 1; // do not move for the first character
            while n > 0 && posi < len {
                // Move to the start of the next character.
                loop {
                    posi += 1;
                    if !cont(posi) {
                        break;
                    }
                }
                n -= 1;
            }
        }
    }
    if n != 0 {
        // The character was not found.
        state.push(Value::Nil)?;
        return Ok(1);
    }
    state.push(Value::Integer(posi + 1))?; // the initial position
    if at(&s, posi as usize) & 0x80 != 0 {
        // A multi-byte character.
        if cont(posi) {
            return Err(state.l_error(b"initial position is a continuation byte"));
        }
        while cont(posi + 1) {
            posi += 1; // to the last continuation byte
        }
    }
    state.push(Value::Integer(posi + 1))?; // the final position
    Ok(2)
}

/// The iteration step of `utf8.codes` (`iter_aux`): the position and code
/// point of the character after control value `n`. The string is read in
/// place, so iterating stays linear in its length.
fn iter_aux(state: &mut State, strict: bool) -> Result<usize, LuaError> {
    let n = state.tointegerx(state.arg(2))?.unwrap_or(0) as u64;
    let step = |s: &[u8]| -> Result<Option<(u64, u32)>, ()> {
        let len = s.len() as u64;
        let mut n = n;
        if n < len {
            while iscont(at(s, n as usize)) {
                n += 1; // go to the next character
            }
        }
        if n >= len {
            return Ok(None); // also for a negative control value
        }
        match utf8_decode(s, n as usize, strict) {
            Some((code, next)) if !iscont(at(s, next)) => Ok(Some((n + 1, code))),
            _ => Err(()),
        }
    };
    let result = match state.arg(1) {
        Value::String(gc) => step(state.heap.get(gc)?.as_bytes()),
        _ => {
            let s = state.check_string(1)?;
            step(&s)
        }
    };
    match result {
        Ok(None) => Ok(0), // no more code points
        Ok(Some((pos, code))) => {
            state.push(Value::Integer(pos as i64))?;
            state.push(Value::Integer(i64::from(code)))?;
            Ok(2)
        }
        Err(()) => Err(state.l_error(MSG_INVALID)),
    }
}

/// `iter_aux` in strict mode (`iter_auxstrict`).
fn iter_auxstrict(state: &mut State) -> Result<usize, LuaError> {
    iter_aux(state, true)
}

/// `iter_aux` in lax mode (`iter_auxlax`).
fn iter_auxlax(state: &mut State) -> Result<usize, LuaError> {
    iter_aux(state, false)
}

/// `utf8.codes(s [, lax])` (`iter_codes`): the iterator triple over the
/// positions and code points of `s`.
fn iter_codes(state: &mut State) -> Result<usize, LuaError> {
    let lax = truthy(state.arg(2));
    let s = state.check_string(1)?;
    if iscont(at(&s, 0)) {
        return Err(state.arg_error(1, MSG_INVALID));
    }
    let iter: RustFn = if lax { iter_auxlax } else { iter_auxstrict };
    let f = state.new_rust_function(iter, Vec::new());
    state.push(f)?;
    // `luaL_checkstring` converted a number argument in place.
    let subject = match state.arg(1) {
        v @ Value::String(_) => v,
        _ => state.string_value(&s),
    };
    state.push(subject)?;
    state.push(Value::Integer(0))?;
    Ok(3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_the_original_utf8() {
        assert_eq!(utf8_decode(b"a", 0, true), Some((0x61, 1)));
        assert_eq!(utf8_decode("é".as_bytes(), 0, true), Some((0xE9, 2)));
        assert_eq!(
            utf8_decode(b"\xF4\x8F\xBF\xBF", 0, true),
            Some((0x10FFFF, 4))
        );
        // Above Unicode and surrogates only in lax mode.
        assert_eq!(utf8_decode(b"\xF4\x90\x80\x80", 0, true), None);
        assert_eq!(
            utf8_decode(b"\xF4\x90\x80\x80", 0, false),
            Some((0x110000, 4))
        );
        assert_eq!(utf8_decode(b"\xED\xA0\x80", 0, true), None);
        assert_eq!(
            utf8_decode(b"\xFD\xBF\xBF\xBF\xBF\xBF", 0, false),
            Some((MAXUTF, 6))
        );
        // Overlong forms, lone bytes and truncated sequences.
        assert_eq!(utf8_decode(b"\xC0\x80", 0, false), None);
        assert_eq!(utf8_decode(b"\x80", 0, false), None);
        assert_eq!(utf8_decode(b"\xE4\xB8", 0, false), None);
        assert_eq!(utf8_decode(b"\xFE", 0, false), None);
    }

    #[test]
    fn relative_positions() {
        assert_eq!(u_posrelat(3, 5), 3);
        assert_eq!(u_posrelat(-1, 5), 5);
        assert_eq!(u_posrelat(-5, 5), 1);
        assert_eq!(u_posrelat(-6, 5), 0);
        assert_eq!(u_posrelat(i64::MIN, 5), 0);
    }
}
