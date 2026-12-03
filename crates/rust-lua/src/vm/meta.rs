//! What happens when an operation needs a metamethod (`ltm.c`, and
//! `luaV_finishget`/`luaV_finishset` of `lvm.c`).
//!
//! The interpreter tries the raw operation first. These helpers look up
//! metamethods and call them through the counted re-entry path.

use super::debug::{is_number, to_integer_ns};
use super::{LuaError, State, ValueRef};
use crate::compile::opcodes::TagMethod;
use crate::heap::{Gc, StaleHandle};
use crate::table::Table;
use crate::value::Value;

/// Maximum number of table redirects (`MAXTAGLOOP`).
const MAX_TAG_LOOP: usize = 2000;

impl State {
    /// Per-type metatable slot (`ttype`); integers and floats share one,
    /// as do Lua and Rust functions. Tables and full userdata use object
    /// slots; light userdata have their own type slot, as in the
    /// reference (`LUA_TLIGHTUSERDATA`).
    #[inline]
    pub(crate) fn type_metatable_index(v: Value) -> usize {
        match v {
            Value::Nil => 0,
            Value::Boolean(_) => 1,
            Value::Integer(_) | Value::Float(_) => 2,
            Value::String(_) => 3,
            Value::Table(_) => 4,
            Value::LuaFunction(_) | Value::RustFunction(_) => 5,
            Value::Userdata(_) => 6,
            Value::Thread(_) => 7,
            Value::LightUserdata(_) => 8,
        }
    }

    /// The object's or type's metatable (`luaT_gettmbyobj`).
    #[inline]
    pub(crate) fn metatable(&self, v: Value) -> Result<Option<Gc<Table>>, StaleHandle> {
        Ok(match v {
            Value::Table(t) => self.heap.get(t)?.metatable(),
            Value::Userdata(u) => self.heap.get(u)?.metatable,
            _ => self.type_metatables[Self::type_metatable_index(v)],
        })
    }

    /// Raw lookup: a metatable's own `__index` must never participate.
    /// Fast events (`__index` ..= `__eq`) use the metatable's negative-lookup
    /// `flags` cache (`fasttm` / `luaT_gettm`).
    #[inline]
    pub(crate) fn get_tm(&self, v: Value, event: TagMethod) -> Result<Value, StaleHandle> {
        let Some(mt) = self.metatable(v)? else {
            return Ok(Value::Nil);
        };
        let mt = self.heap.get(mt)?;
        let idx = event as usize;
        let name = self.tm_names[idx];
        let hash = self.tm_hashes[idx];
        Ok(if (event as u8) <= (TagMethod::Eq as u8) {
            mt.fast_tm(name, hash, 1 << (event as u8))
        } else {
            mt.get_short_str(name, hash)
        })
    }

    /// `luaT_callTMres` / `luaT_callTM`. Anchor all arguments before a
    /// call can collect, request exactly one result (or discard all), and
    /// restore the caller's top. Errors retain the stack for unwinding.
    pub(crate) fn call_tm(
        &mut self,
        tm: Value,
        args: &[Value],
        result: bool,
    ) -> Result<Value, LuaError> {
        let top = self.thread.top;
        self.check_stack(args.len() + 1)?;
        self.thread.stack[top] = tm;
        self.thread.stack[top + 1..top + 1 + args.len()].copy_from_slice(args);
        self.thread.top = top + 1 + args.len();
        // Only Lua code can be resumed in the middle of an operation.
        if self.ci().is_lua() {
            self.call(top, i32::from(result))?;
        } else {
            self.call_noyield(top, i32::from(result))?;
        }
        let value = if result {
            self.thread.stack[top]
        } else {
            Value::Nil
        };
        self.thread.top = top;
        Ok(value)
    }

    /// First operand's method takes precedence (`callbinTM`). A present
    /// non-function method is called too, possibly through `__call`.
    fn bin_tm(&mut self, a: Value, b: Value, event: TagMethod) -> Result<Option<Value>, LuaError> {
        let mut tm = self.get_tm(a, event)?;
        if tm.is_nil() {
            tm = self.get_tm(b, event)?;
        }
        if tm.is_nil() {
            Ok(None)
        } else {
            self.call_tm(tm, &[a, b], true).map(Some)
        }
    }

    /// `t[key]` after the raw access found nothing: `t` is not a table, or
    /// the field is absent (`luaV_finishget`).
    pub(crate) fn finish_get(
        &mut self,
        t: Value,
        at: ValueRef,
        key: Value,
        hash: Option<u32>,
    ) -> Result<Value, LuaError> {
        let mut t = t;
        let mut at = at;
        let index_name = self.tm_names[TagMethod::Index as usize];
        let index_hash = self.tm_hashes[TagMethod::Index as usize];
        let mut cur_mt = self.metatable(t)?;
        for _ in 0..MAX_TAG_LOOP {
            let Some(mt_handle) = cur_mt else {
                return if matches!(t, Value::Table(_)) {
                    Ok(Value::Nil)
                } else {
                    Err(self.typeerror(t, at, "index"))
                };
            };
            let mt_tab = self.heap.get(mt_handle)?;
            let tm = mt_tab.fast_tm(index_name, index_hash, 1 << (TagMethod::Index as u8));
            if tm.is_nil() {
                return if matches!(t, Value::Table(_)) {
                    Ok(Value::Nil)
                } else {
                    Err(self.typeerror(t, at, "index"))
                };
            }
            if is_function(tm) {
                return self.call_tm(tm, &[t, key], true);
            }
            t = tm;
            at = ValueRef::Other;
            if let Value::Table(h) = t {
                let table = self.heap.get(h)?;
                let next_mt = table.metatable();
                let v = match (key, hash) {
                    (Value::String(s), Some(hash)) => table.get_short_str(s, hash),
                    (Value::Integer(k), _) => table.get_int(k),
                    _ => self.heap.table_get(h, key)?,
                };
                if !v.is_nil() {
                    return Ok(v);
                }
                cur_mt = next_mt;
            } else {
                cur_mt = self.metatable(t)?;
            }
        }
        Err(self.runerror("'__index' chain too long; possible loop"))
    }

    /// `t[key] = v` after the raw access did not apply: `t` is not a table,
    /// or the field is absent (`luaV_finishset`).
    pub(crate) fn finish_set(
        &mut self,
        t: Value,
        at: ValueRef,
        key: Value,
        v: Value,
        hash: Option<u32>,
    ) -> Result<(), LuaError> {
        let mut t = t;
        let mut at = at;
        for _ in 0..MAX_TAG_LOOP {
            let tm = self.get_tm(t, TagMethod::NewIndex)?;
            if tm.is_nil() {
                return match t {
                    Value::Table(h) => self.table_set_with_hash(h, key, hash, v),
                    _ => Err(self.typeerror(t, at, "index")),
                };
            }
            if is_function(tm) {
                self.call_tm(tm, &[t, key, v], false)?;
                return Ok(());
            }
            t = tm;
            at = ValueRef::Other;
            if let Value::Table(h) = t {
                if self.heap.table_set_existing(h, key, hash, v)? {
                    return Ok(());
                }
            }
        }
        Err(self.runerror("'__newindex' chain too long; possible loop"))
    }

    /// An arithmetic or bitwise operation on values that are not both
    /// numbers, or a bitwise operation on floats without an integer value
    /// (`luaT_trybinTM`). Returns the result of the metamethod.
    pub(crate) fn try_bin_tm(
        &mut self,
        p1: (Value, ValueRef),
        p2: (Value, ValueRef),
        event: TagMethod,
    ) -> Result<Value, LuaError> {
        if let Some(v) = self.bin_tm(p1.0, p2.0, event)? {
            return Ok(v);
        }
        match event {
            TagMethod::BAnd
            | TagMethod::BOr
            | TagMethod::BXor
            | TagMethod::Shl
            | TagMethod::Shr
            | TagMethod::BNot => {
                if is_number(p1.0) && is_number(p2.0) {
                    Err(self.tointerror(p1, p2))
                } else {
                    Err(self.opinterror(p1, p2, "perform bitwise operation on"))
                }
            }
            _ => Err(self.opinterror(p1, p2, "perform arithmetic on")),
        }
    }

    /// [`try_bin_tm`](Self::try_bin_tm) with the operands swapped if
    /// `flip` (`luaT_trybinassocTM`): the constant operand of
    /// `OP_MMBINK`/`OP_MMBINI` was the first one.
    pub(crate) fn try_bin_assoc_tm(
        &mut self,
        p1: (Value, ValueRef),
        p2: (Value, ValueRef),
        flip: bool,
        event: TagMethod,
    ) -> Result<Value, LuaError> {
        if flip {
            self.try_bin_tm(p2, p1, event)
        } else {
            self.try_bin_tm(p1, p2, event)
        }
    }

    /// A concatenation of the two values on top of the stack that are not
    /// both strings or numbers (`luaT_tryconcatTM`). The result replaces
    /// the first one.
    pub(crate) fn try_concat_tm(&mut self) -> Result<(), LuaError> {
        let top = self.thread.top;
        let p1 = (self.thread.stack[top - 2], ValueRef::Stack(top - 2));
        let p2 = (self.thread.stack[top - 1], ValueRef::Stack(top - 1));
        match self.bin_tm(p1.0, p2.0, TagMethod::Concat)? {
            Some(v) => {
                self.thread.stack[top - 2] = v;
                Ok(())
            }
            None => Err(self.concaterror(p1, p2)),
        }
    }

    /// An order comparison of values that are not both numbers or both
    /// strings (`luaT_callorderTM`).
    pub(crate) fn call_order_tm(
        &mut self,
        p1: Value,
        p2: Value,
        event: TagMethod,
    ) -> Result<bool, LuaError> {
        match self.bin_tm(p1, p2, event)? {
            Some(v) => Ok(!super::execute::is_false(v)),
            None => Err(self.ordererror(p1, p2)),
        }
    }

    /// An order comparison with an immediate operand `v2` that was a float
    /// in the source if `isfloat`, and the first operand if `flip`
    /// (`luaT_callorderiTM`).
    pub(crate) fn call_order_i_tm(
        &mut self,
        p1: Value,
        v2: i32,
        flip: bool,
        isfloat: bool,
        event: TagMethod,
    ) -> Result<bool, LuaError> {
        let aux = if isfloat {
            Value::Float(f64::from(v2))
        } else {
            Value::Integer(i64::from(v2))
        };
        if flip {
            self.call_order_tm(aux, p1, event)
        } else {
            self.call_order_tm(p1, aux, event)
        }
    }

    /// The result of `__eq` for two different tables or userdata
    /// (`luaV_equalobj` with a metamethod).
    pub(crate) fn eq_tm(&mut self, t1: Value, t2: Value) -> Result<bool, LuaError> {
        Ok(self
            .bin_tm(t1, t2, TagMethod::Eq)?
            .is_some_and(|v| !super::execute::is_false(v)))
    }

    /// `#v` for a value that is not a string or a table without `__len`
    /// (`luaV_objlen`, default case).
    pub(crate) fn len_tm(&mut self, v: Value, at: ValueRef) -> Result<Value, LuaError> {
        let tm = self.get_tm(v, TagMethod::Len)?;
        if tm.is_nil() {
            Err(self.typeerror(v, at, "get length of"))
        } else {
            self.call_tm(tm, &[v, v], true)
        }
    }
}

/// Whether a bitwise fast path applies: both operands have integer values.
pub(crate) fn int_operands(a: Value, b: Value) -> Option<(i64, i64)> {
    Some((to_integer_ns(a)?, to_integer_ns(b)?))
}

/// Only actual functions end an indexing chain; callable tables redirect.
fn is_function(v: Value) -> bool {
    matches!(v, Value::LuaFunction(_) | Value::RustFunction(_))
}
