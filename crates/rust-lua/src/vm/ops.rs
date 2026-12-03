//! Comparison, equality, length and concatenation (`lvm.c`).
//!
//! The raw cases are here; when an operation needs a metamethod these
//! functions call `meta.rs`.

use alloc::vec::Vec;
use core::cmp::Ordering;

use super::debug::{as_number, is_number};
use super::{LuaError, State, ValueRef};
use crate::compile::opcodes::TagMethod;
use crate::number::{num_le, num_lt, push_number};
use crate::value::{LuaString, Value};

impl State {
    /// The order of two strings (`l_strcmp`). With the C locale `strcoll`
    /// compares bytes, and the reference's handling of embedded zeros gives
    /// the plain lexicographic byte order.
    fn str_cmp(&self, a: Value, b: Value) -> Result<Option<Ordering>, LuaError> {
        match (a, b) {
            (Value::String(x), Value::String(y)) => {
                let (x, y) = (self.heap.get(x)?, self.heap.get(y)?);
                Ok(Some(x.as_bytes().cmp(y.as_bytes())))
            }
            _ => Ok(None),
        }
    }

    /// `a < b` (`luaV_lessthan`).
    #[inline]
    pub(crate) fn less_than(&mut self, a: Value, b: Value) -> Result<bool, LuaError> {
        if let (Some(x), Some(y)) = (as_number(a), as_number(b)) {
            return Ok(num_lt(x, y)); // `LTnum`
        }
        match self.str_cmp(a, b)? {
            Some(order) => Ok(order == Ordering::Less),
            None => self.call_order_tm(a, b, TagMethod::Lt), // `lessthanothers`
        }
    }

    /// `a <= b` (`luaV_lessequal`).
    #[inline]
    pub(crate) fn less_equal(&mut self, a: Value, b: Value) -> Result<bool, LuaError> {
        if let (Some(x), Some(y)) = (as_number(a), as_number(b)) {
            return Ok(num_le(x, y)); // `LEnum`
        }
        match self.str_cmp(a, b)? {
            Some(order) => Ok(order != Ordering::Greater),
            None => self.call_order_tm(a, b, TagMethod::Le), // `lessequalothers`
        }
    }

    /// `a == b` (`luaV_equalobj`): raw equality, and `__eq` for two
    /// different tables or two different userdata.
    #[inline]
    pub(crate) fn equal_obj(&mut self, a: Value, b: Value) -> Result<bool, LuaError> {
        if self.heap.raw_equal(a, b)? {
            return Ok(true);
        }
        match (a, b) {
            (Value::Table(_), Value::Table(_)) | (Value::Userdata(_), Value::Userdata(_)) => {
                self.eq_tm(a, b)
            }
            _ => Ok(false),
        }
    }

    /// `#v` (`luaV_objlen`).
    #[inline]
    pub(crate) fn obj_len(&mut self, v: Value, at: ValueRef) -> Result<Value, LuaError> {
        match v {
            Value::Table(t) => {
                let tm = self.get_tm(v, TagMethod::Len)?;
                if tm.is_nil() {
                    Ok(Value::Integer(self.heap.table_len(t)?))
                } else {
                    self.call_tm(tm, &[v, v], true)
                }
            }
            Value::String(s) => Ok(Value::Integer(self.heap.get(s)?.len() as i64)),
            _ => self.len_tm(v, at),
        }
    }

    /// Converts the number at stack slot `idx` to a string in place, if it
    /// is one (the `tostring` macro of `luaV_concat`, `luaO_tostring`).
    /// Returns whether the slot holds a string afterwards.
    fn tostring_in_place(&mut self, idx: usize) -> bool {
        let v = self.thread.stack[idx];
        match as_number(v) {
            Some(n) => {
                let mut buf = Vec::new();
                push_number(&mut buf, n);
                let s = self.heap.new_string(&buf);
                self.thread.stack[idx] = Value::String(s);
                true
            }
            None => matches!(v, Value::String(_)),
        }
    }

    /// Whether stack slot `idx` holds the empty string (`isemptystr`).
    fn is_empty_str(&self, idx: usize) -> Result<bool, LuaError> {
        match self.thread.stack[idx] {
            Value::String(s) => Ok(self.heap.get(s)?.is_empty()),
            _ => Ok(false),
        }
    }

    /// Concatenates the `total` values below the top into one, which
    /// replaces them (`luaV_concat`). Numbers are converted to strings;
    /// other values need `__concat`. Like the reference, it works from the
    /// right, joining as many strings at once as it can.
    pub(crate) fn concat(&mut self, mut total: usize) -> Result<(), LuaError> {
        while total > 1 {
            let top = self.thread.top;
            let mut n = 2; // values handled in this pass
            let first_ok = {
                let v = self.thread.stack[top - 2];
                matches!(v, Value::String(_)) || is_number(v)
            };
            if !first_ok || !self.tostring_in_place(top - 1) {
                self.try_concat_tm()?;
            } else if self.is_empty_str(top - 1)? {
                // The result is the first operand.
                self.tostring_in_place(top - 2);
            } else if self.is_empty_str(top - 2)? {
                // The result is the second operand.
                self.thread.stack[top - 2] = self.thread.stack[top - 1];
            } else {
                // At least two strings: take as many as possible.
                n = 1;
                while n < total && self.tostring_in_place(top - n - 1) {
                    n += 1;
                }
                let mut total_len = 0usize;
                let mut overflow = false;
                for &v in &self.thread.stack[top - n..top] {
                    if let Value::String(s) = v {
                        match total_len.checked_add(self.heap.get(s)?.len()) {
                            Some(next) => total_len = next,
                            None => {
                                overflow = true;
                                break;
                            }
                        }
                    }
                }
                if overflow {
                    return Err(self.memory_error());
                }
                self.check_memory(core::mem::size_of::<LuaString>().saturating_add(total_len))?;
                let mut buf = Vec::new();
                if buf.try_reserve_exact(total_len).is_err() {
                    return Err(self.memory_error());
                }
                for &v in &self.thread.stack[top - n..top] {
                    if let Value::String(s) = v {
                        buf.extend_from_slice(self.heap.get(s)?.as_bytes());
                    }
                }
                let s = self.heap.new_string(&buf);
                self.thread.stack[top - n] = Value::String(s);
            }
            total -= n - 1;
            self.thread.top -= n - 1;
        }
        Ok(())
    }
}
