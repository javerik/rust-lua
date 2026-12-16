//! The `table` library (`ltablib.c`, manual §6.6): `concat`, `create`,
//! `insert`, `move`, `pack`, `remove`, `sort` and `unpack`.
//!
//! Like the reference, every element access goes through `lua_geti`/
//! `lua_seti` ([`State::get_index`], [`State::set_index`]) and lengths
//! through `luaL_len` ([`State::len_of`]), so `__index`, `__newindex` and
//! `__len` are honoured, and a value that is not a table qualifies when its
//! metatable has the metamethods the function needs (`checktab`).
//!
//! Values the functions hold while Lua code can run (a metamethod, the
//! order function of `sort`) are kept on the stack, as in the reference, so
//! the collector sees them.

use alloc::vec::Vec;

use super::builtins::is_function;
use super::lauxlib::truthy;
use super::{LuaError, State};
use crate::number::{Number, push_integer, push_number};
use crate::table::{MAX_HSIZE, Table, TableError};
use crate::value::{LuaString, RustFn, Value};

/// The functions of the library (`tab_funcs`), in the reference order.
const FUNCS: [(&str, RustFn); 8] = [
    ("concat", concat),
    ("create", create),
    ("insert", insert),
    ("pack", pack),
    ("unpack", unpack),
    ("remove", remove),
    ("move", move_),
    ("sort", sort),
];

/// Opens the `table` library (`luaopen_table`, `luaL_requiref`).
pub(super) fn open(state: &mut State) {
    // Nothing here is a safe point, so the new table needs no root. A live
    // table and string keys: none of this can fail.
    if let Ok(lib) = state.new_lib_table(&FUNCS) {
        let _ = state.set_global("table", Value::Table(lib));
        let _ = state.set_loaded("table", Value::Table(lib));
    }
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// What a value must support to stand in for a table (`TAB_R`, `TAB_W`,
/// `TAB_L`).
const TAB_R: u8 = 1;
const TAB_W: u8 = 2;
const TAB_L: u8 = 4;
const TAB_RW: u8 = TAB_R | TAB_W;

/// Argument `arg` must be a table, or have a metatable with the
/// metamethods `what` needs (`checktab`); strings have a length without
/// `__len`. Otherwise it is the type error for a table.
fn checktab(state: &mut State, arg: usize, what: u8) -> Result<(), LuaError> {
    let v = state.arg(arg);
    if matches!(v, Value::Table(_)) && !state.arg_missing(arg) {
        return Ok(());
    }
    let ok = match state.metatable(v)? {
        Some(mt) => {
            let has = |state: &mut State, name: &str| -> Result<bool, LuaError> {
                Ok(!state.raw_get_str(mt, name)?.is_nil())
            };
            (what & TAB_R == 0 || has(state, "__index")?)
                && (what & TAB_W == 0 || has(state, "__newindex")?)
                && (what & TAB_L == 0 || matches!(v, Value::String(_)) || has(state, "__len")?)
        }
        None => false,
    };
    if ok {
        Ok(())
    } else {
        Err(state.type_error(arg, "table"))
    }
}

/// The length of argument `arg` after checking it with `what` and
/// [`TAB_L`] (`aux_getn`).
fn aux_getn(state: &mut State, arg: usize, what: u8) -> Result<i64, LuaError> {
    checktab(state, arg, what | TAB_L)?;
    let t = state.arg(arg);
    if let Value::Table(h) = t {
        if state.metatable(t)?.is_none() {
            return Ok(state.heap.table_len(h)?);
        }
    }
    state.len_of(t)
}

/// Pushes `t[i]` of argument 1, with `__index` (`lua_geti(L, 1, i)`).
#[inline]
fn geti(state: &mut State, i: i64) -> Result<(), LuaError> {
    let t = state.arg(1);
    let v = state.get_i(t, i)?;
    state.push(v)
}

/// Pops the top value into `t[i]` of the table `t`, with `__newindex`
/// (`lua_seti`). The value stays on the stack while a metamethod runs.
#[inline]
fn seti(state: &mut State, t: Value, i: i64) -> Result<(), LuaError> {
    let v = state.thread.stack[state.thread.top - 1];
    state.set_i(t, i, v)?;
    state.thread.top -= 1;
    Ok(())
}

/// Removes the `n` top values (`lua_pop`).
fn pop(state: &mut State, n: usize) {
    state.thread.top -= n;
}

// ---------------------------------------------------------------------------
// The functions
// ---------------------------------------------------------------------------

/// `table.create(nseq [, nrec])` (`tcreate`): a new table with room for
/// `nseq` array elements and `nrec` other fields.
fn create(state: &mut State) -> Result<usize, LuaError> {
    let sizeseq = state.check_integer(1)? as u64;
    let sizerest = state.opt_integer(2, 0)? as u64;
    if sizeseq > i32::MAX as u64 {
        return Err(state.arg_error(1, b"out of range"));
    }
    if sizerest > i32::MAX as u64 {
        return Err(state.arg_error(2, b"out of range"));
    }
    if sizerest as usize > MAX_HSIZE {
        return Err(state.runerror(TableError::Overflow.message()));
    }
    let needed = Table::layout_bytes(sizeseq as usize, sizerest as usize)
        .and_then(|bytes| bytes.checked_add(core::mem::size_of::<Table>()))
        .ok_or_else(|| state.memory_error())?;
    state.check_memory(needed)?;
    let table = Table::try_with_capacity(sizeseq as usize, sizerest as usize).map_err(|e| {
        if e == TableError::NoMemory {
            state.memory_error()
        } else {
            state.runerror(e.message())
        }
    })?;
    let t = state.heap.alloc(table);
    state.push(Value::Table(t))?;
    Ok(1)
}

/// `table.insert(t, [pos,] value)` (`tinsert`): inserts `value` at `pos`
/// (by default at the end), moving the elements from there up.
fn insert(state: &mut State) -> Result<usize, LuaError> {
    let t = state.arg(1);
    let argc = state.arg_count();
    if argc == 2 {
        if let Value::Table(h) = t {
            let v = state.thread.stack[state.thread.top - 1];
            match state.heap.table_insert_end_fast(h, v)? {
                None => {
                    state.thread.top -= 1;
                    return Ok(0);
                }
                Some(0) => {} // has metatable, fall through
                Some(e) => {
                    state.table_set_int(h, e, v)?;
                    state.thread.top -= 1;
                    return Ok(0);
                }
            }
        }
    }
    // The first empty element.
    let e = aux_getn(state, 1, TAB_RW)?.wrapping_add(1);
    let pos = match argc {
        2 => e,
        3 => {
            let pos = state.check_integer(2)?;
            // `pos` must be in [1, e].
            if (pos as u64).wrapping_sub(1) >= e as u64 {
                return Err(state.arg_error(2, b"position out of bounds"));
            }
            let mut i = e;
            while i > pos {
                // t[i] = t[i - 1]
                geti(state, i - 1)?;
                seti(state, t, i)?;
                i -= 1;
            }
            pos
        }
        _ => return Err(state.l_error(b"wrong number of arguments to 'insert'")),
    };
    // t[pos] = v, the last argument.
    seti(state, t, pos)?;
    Ok(0)
}

/// `table.remove(t [, pos])` (`tremove`): removes and returns `t[pos]` (by
/// default the last element), moving the elements after it down.
fn remove(state: &mut State) -> Result<usize, LuaError> {
    let t = state.arg(1);
    if state.arg_count() <= 1 || state.arg(2).is_nil() {
        if let Value::Table(h) = t {
            if let Some(res) = state.heap.table_remove_end_fast(h)? {
                state.push(res)?;
                return Ok(1);
            }
        }
    }
    let size = aux_getn(state, 1, TAB_RW)?;
    let mut pos = state.opt_integer(2, size)?;
    // A given `pos` must be in [1, size + 1].
    if pos != size && (pos as u64).wrapping_sub(1) > size as u64 {
        return Err(state.arg_error(2, b"position out of bounds"));
    }
    geti(state, pos)?; // the result, t[pos]
    while pos < size {
        // t[pos] = t[pos + 1]
        geti(state, pos + 1)?;
        seti(state, t, pos)?;
        pos += 1;
    }
    state.push(Value::Nil)?;
    seti(state, t, pos)?; // remove the entry t[pos]
    Ok(1)
}

/// `table.move(a1, f, e, t [, a2])` (`tmove`): copies `a1[f..e]` to
/// `a2[t..]` (`a2` defaults to `a1`) and returns `a2`. The copy runs in
/// increasing order unless the ranges overlap that way.
fn move_(state: &mut State) -> Result<usize, LuaError> {
    let f = state.check_integer(2)?;
    let e = state.check_integer(3)?;
    let t = state.check_integer(4)?;
    // The destination table.
    let tt = if state.arg_missing(5) || state.arg(5).is_nil() {
        1
    } else {
        5
    };
    checktab(state, 1, TAB_R)?;
    checktab(state, tt, TAB_W)?;
    if e >= f {
        if !(f > 0 || e < i64::MAX + f) {
            return Err(state.arg_error(3, b"too many elements to move"));
        }
        let n = e - f + 1; // the number of elements to move
        if t > i64::MAX - n + 1 {
            return Err(state.arg_error(4, b"destination wrap around"));
        }
        let dest = state.arg(tt);
        let forward = t > e || t <= f || (tt != 1 && !state.equal_obj(state.arg(1), dest)?);
        let copy = |state: &mut State, i: i64| -> Result<(), LuaError> {
            geti(state, f + i)?;
            seti(state, dest, t + i)
        };
        if forward {
            for i in 0..n {
                copy(state, i)?;
            }
        } else {
            for i in (0..n).rev() {
                copy(state, i)?;
            }
        }
    }
    let dest = state.arg(tt);
    state.push(dest)?;
    Ok(1)
}

/// Appends `t[i]` of argument 1 to `buf` (`addfield`): it must be a
/// string or a number.
fn addfield(state: &mut State, buf: &mut Vec<u8>, i: i64) -> Result<(), LuaError> {
    let t = state.arg(1);
    let v = state.get_i(t, i)?;
    match v {
        Value::String(s) => {
            let piece_len = state.heap.get(s)?.len();
            let needed = core::mem::size_of::<LuaString>()
                .saturating_add(buf.len())
                .saturating_add(piece_len);
            // Keep `s` rooted if `check_memory` triggers emergency GC.
            let root = state.rust_roots.add(v);
            let res = state.check_memory(needed);
            state.rust_roots.remove(root);
            res?;
            buf.extend_from_slice(state.heap.get(s)?.as_bytes());
        }
        Value::Integer(i) => push_number(buf, Number::Int(i)),
        Value::Float(f) => push_number(buf, Number::Float(f)),
        _ => {
            let mut msg = b"invalid value (".to_vec();
            msg.extend_from_slice(v.type_name().as_bytes());
            msg.extend_from_slice(b") at index ");
            push_integer(&mut msg, i);
            msg.extend_from_slice(b" in table for 'concat'");
            return Err(state.l_error(&msg));
        }
    }
    Ok(())
}

/// `table.concat(list [, sep [, i [, j]]])` (`tconcat`): the strings or
/// numbers `list[i]` to `list[j]` joined by `sep`.
fn concat(state: &mut State) -> Result<usize, LuaError> {
    let last = aux_getn(state, 1, TAB_R)?;
    let sep = state.opt_string(2, Some(b""))?.unwrap_or_default();
    let mut i = state.opt_integer(3, 1)?;
    let last = state.opt_integer(4, last)?;
    let mut buf = Vec::new();
    while i < last {
        addfield(state, &mut buf, i)?;
        if !sep.is_empty() {
            let needed = core::mem::size_of::<LuaString>()
                .saturating_add(buf.len())
                .saturating_add(sep.len());
            state.check_memory(needed)?;
            buf.extend_from_slice(&sep);
        }
        i += 1;
    }
    if i == last {
        // the last value, if the interval was not empty
        addfield(state, &mut buf, i)?;
    }
    state.check_memory(core::mem::size_of::<LuaString>().saturating_add(buf.len()))?;
    let result = state.string_value_owned(buf);
    state.push(result)?;
    Ok(1)
}

/// `table.pack(...)` (`tpack`): a new table with the arguments at 1..n and
/// the field `n` with their number.
fn pack(state: &mut State) -> Result<usize, LuaError> {
    let n = state.arg_count();
    let needed = Table::layout_bytes(n, 1)
        .and_then(|bytes| bytes.checked_add(core::mem::size_of::<Table>()))
        .ok_or_else(|| state.memory_error())?;
    state.check_memory(needed)?;
    let t = state.heap.alloc(Table::with_capacity(n, 1));
    // A new table has no metatable: these are raw sets, which cannot fail
    // for integer and string keys of a live table.
    for i in 1..=n {
        let v = state.arg(i);
        state.table_set_int(t, i as i64, v)?;
    }
    state.raw_set_str(t, "n", Value::Integer(n as i64))?;
    state.push(Value::Table(t))?;
    Ok(1)
}

/// `table.unpack(list [, i [, j]])` (`tunpack`): `list[i]` to `list[j]` as
/// multiple results.
fn unpack(state: &mut State) -> Result<usize, LuaError> {
    let len = aux_getn(state, 1, TAB_R)?;
    let mut i = state.opt_integer(2, 1)?;
    let e = if state.arg(3).is_nil() {
        len
    } else {
        state.check_integer(3)?
    };
    if i > e {
        return Ok(0); // empty range
    }
    // The number of elements minus 1.
    let n = (e as u64).wrapping_sub(i as u64);
    // `lua_checkstack`: the stack can grow to the limit, no further.
    if n >= i32::MAX as u64 || state.thread.top + n as usize + 1 > state.max_lua_stack {
        return Err(state.l_error(b"too many results to unpack"));
    }
    let n = n as usize + 1;
    state.check_stack(n)?;
    // Push list[i..e - 1], then list[e], so `i` never overflows.
    while i < e {
        geti(state, i)?;
        i += 1;
    }
    geti(state, e)?;
    Ok(n)
}

// ---------------------------------------------------------------------------
// Quicksort (based on 'Algorithms in MODULA-3', Robert Sedgewick;
// Addison-Wesley, 1993.)
// ---------------------------------------------------------------------------

/// Arrays larger than this may use randomized pivots (`RANLIMIT`).
const RANLIMIT: u32 = 100;

/// Pushes `t[i]` of `t` onto the stack during `sort` (which has already
/// reserved stack space), with `__index` (`lua_geti(L, 1, i)`).
#[inline]
fn geti_sort(state: &mut State, t: Value, i: u32) -> Result<(), LuaError> {
    let top = state.thread.top;
    // Place a split array hit directly in its reserved sort stack slot.
    if let Value::Table(h) = t {
        if state
            .heap
            .get(h)?
            .array_get_int_with(i64::from(i), |v| state.thread.stack[top] = v)
        {
            state.thread.top = top + 1;
            return Ok(());
        }
    }
    let v = state.get_i(t, i64::from(i))?;
    state.thread.stack[top] = v;
    state.thread.top = top + 1;
    Ok(())
}

/// Pops the two top values into `a[i]` (the top one) and `a[j]` (`set2`).
#[inline]
fn set2(state: &mut State, t: Value, i: u32, j: u32) -> Result<(), LuaError> {
    seti(state, t, i64::from(i))?;
    seti(state, t, i64::from(j))
}

/// Whether the value at stack slot `a` is less than the one at `b` in the
/// order of the sort (`sort_comp`): `<` with metamethods, or the order
/// function `comp` of argument 2, called without allowing a yield.
#[inline]
fn sort_comp(state: &mut State, comp: Value, a: usize, b: usize) -> Result<bool, LuaError> {
    let (va, vb) = (state.thread.stack[a], state.thread.stack[b]);
    if comp.is_nil() {
        return match (va, vb) {
            (Value::Integer(x), Value::Integer(y)) => Ok(x < y),
            (Value::Float(x), Value::Float(y)) => Ok(x < y),
            _ => state.less_than(va, vb),
        };
    }
    let func = state.thread.top;
    // One bounds check for the three slots (`sort` reserved them).
    state.thread.stack[func..func + 3].copy_from_slice(&[comp, va, vb]);
    state.thread.top = func + 3;
    state.call_noyield(func, 1)?;
    let res = truthy(state.thread.stack[func]);
    state.thread.top = func;
    Ok(res)
}

/// The stack slot `n` values below the top (index `-n`).
#[inline]
fn top(state: &State, n: usize) -> usize {
    state.thread.top - n
}

/// The error of an order function that is not a strict order.
#[cold]
fn invalid_order(state: &mut State) -> LuaError {
    state.l_error(b"invalid order function for sorting")
}

/// The partition (`partition`): the pivot P is on top of the stack, and
/// `a[lo] <= P == a[up - 1] <= a[up]`, so it only has to partition
/// `lo + 1 .. up - 2`. Afterwards `a[lo .. i - 1] <= a[i] == P <=
/// a[i + 1 .. up]`; returns `i`.
fn partition(state: &mut State, t: Value, comp: Value, lo: u32, up: u32) -> Result<u32, LuaError> {
    let mut i = lo; // incremented before its first use
    let mut j = up - 1; // decremented before its first use
    // Invariant: a[lo .. i] <= P <= a[j .. up].
    loop {
        // Repeat ++i while a[i] < P.
        loop {
            i += 1;
            geti_sort(state, t, i)?;
            if !sort_comp(state, comp, top(state, 1), top(state, 2))? {
                break;
            }
            if i == up - 1 {
                // a[up - 1] < P == a[up - 1]
                return Err(invalid_order(state));
            }
            pop(state, 1); // remove a[i]
        }
        // Now a[i] >= P and a[lo .. i - 1] < P.
        // Repeat --j while P < a[j].
        loop {
            j = j.wrapping_sub(1);
            geti_sort(state, t, j)?;
            if !sort_comp(state, comp, top(state, 3), top(state, 1))? {
                break;
            }
            if j < i {
                // j <= i - 1 and a[j] > P, contradicting the above
                return Err(invalid_order(state));
            }
            pop(state, 1); // remove a[j]
        }
        // Now a[j] <= P and a[j + 1 .. up] >= P.
        if j < i {
            // No elements out of place: a[lo .. i - 1] <= P <= a[j + 1 .. i .. up].
            pop(state, 1); // pop a[j]
            // Swap the pivot (a[up - 1]) with a[i].
            set2(state, t, up - 1, i)?;
            return Ok(i);
        }
        // Swap a[i] and a[j] to restore the invariant, and repeat.
        set2(state, t, i, j)?;
    }
}

/// An element in the middle (the 2nd and 3rd quarters) of `[lo, up]`,
/// "randomized" by `rnd` (`choosePivot`).
#[inline]
fn choose_pivot(lo: u32, up: u32, rnd: u32) -> u32 {
    let r4 = (up - lo) / 4; // range / 4
    (rnd ^ lo ^ up) % (r4 * 2) + (lo + r4)
}

/// Quicksort of `a[lo .. up]` (`auxsort`). It recurses only into the
/// smaller part, so the Rust recursion is at most about 31 levels deep.
fn auxsort(
    state: &mut State,
    t: Value,
    comp: Value,
    mut lo: u32,
    mut up: u32,
    mut rnd: u32,
) -> Result<(), LuaError> {
    while lo < up {
        // Sort the elements `lo`, `p` and `up`.
        geti_sort(state, t, lo)?;
        geti_sort(state, t, up)?;
        if sort_comp(state, comp, top(state, 1), top(state, 2))? {
            set2(state, t, lo, up)?; // a[up] < a[lo]: swap them
        } else {
            pop(state, 2);
        }
        if up - lo == 1 {
            return Ok(()); // only 2 elements, already sorted
        }
        let mut p = if up - lo < RANLIMIT || rnd == 0 {
            (lo + up) / 2 // the middle element is a good pivot
        } else {
            choose_pivot(lo, up, rnd) // worth a random pivot
        };
        geti_sort(state, t, p)?;
        geti_sort(state, t, lo)?;
        if sort_comp(state, comp, top(state, 2), top(state, 1))? {
            set2(state, t, p, lo)?; // a[p] < a[lo]: swap them
        } else {
            pop(state, 1); // remove a[lo]
            geti_sort(state, t, up)?;
            if sort_comp(state, comp, top(state, 1), top(state, 2))? {
                set2(state, t, p, up)?; // a[up] < a[p]: swap them
            } else {
                pop(state, 2);
            }
        }
        if up - lo == 2 {
            return Ok(()); // only 3 elements, already sorted
        }
        geti_sort(state, t, p)?; // the middle element, the pivot
        let pivot = state.thread.stack[top(state, 1)];
        let top_idx = state.thread.top;
        state.thread.stack[top_idx] = pivot;
        state.thread.top = top_idx + 1;
        geti_sort(state, t, up - 1)?; // a[up - 1]
        set2(state, t, p, up - 1)?; // swap the pivot (a[p]) with a[up - 1]
        p = partition(state, t, comp, lo, up)?;
        // a[lo .. p - 1] <= a[p] == P <= a[p + 1 .. up]
        let n;
        if p - lo < up - p {
            // The lower interval is smaller: recurse into it, and loop
            // for the upper one.
            auxsort(state, t, comp, lo, p - 1, rnd)?;
            n = p - lo;
            lo = p + 1;
        } else {
            auxsort(state, t, comp, p + 1, up, rnd)?;
            n = up - p;
            up = p - 1;
        }
        if up.wrapping_sub(lo) / 128 > n {
            // The partition was too imbalanced: try a new randomization.
            rnd = state.make_seed();
        }
    }
    Ok(())
}

/// `table.sort(list [, comp])` (`sort`): sorts `list[1..#list]` in place
/// with `<` or the order function `comp`; an order function that is not a
/// strict order can raise `invalid order function for sorting`.
fn sort(state: &mut State) -> Result<usize, LuaError> {
    let n = aux_getn(state, 1, TAB_RW)?;
    if n > 1 {
        if n >= i64::from(i32::MAX) {
            return Err(state.arg_error(1, b"array too big"));
        }
        let comp = state.arg(2);
        if !comp.is_nil() && !is_function(comp) {
            return Err(state.type_error(2, "function"));
        }
        // Exactly two arguments (`lua_settop(L, 2)`).
        let argc = state.arg_count();
        if argc > 2 {
            pop(state, argc - 2);
        }
        for _ in argc..2 {
            state.push(Value::Nil)?;
        }
        state.check_stack(8)?;
        let th = &mut *state.thread;
        if let Some(ci) = th.frames.last_mut() {
            ci.top = ci.top.max(th.top + 8);
        }
        let t = state.arg(1);
        if comp.is_nil() {
            if let Value::Table(h) = t {
                if state.heap.table_sort_fast(h, n as usize)? {
                    return Ok(0);
                }
            }
        }
        auxsort(state, t, comp, 1, n as u32, 0)?;
    }
    Ok(0)
}
