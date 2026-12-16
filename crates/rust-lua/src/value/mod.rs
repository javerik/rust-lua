//! Lua values (manual §2.1).
//!
//! A [`Value`] is 16 bytes and `Copy`. Numbers and booleans are stored inline.
//! Strings, tables, functions, full userdata and threads live in the
//! [`Heap`](crate::heap::Heap) and a value holds a [`Gc`] handle to them.
//!
//! `Value` deliberately does not implement `PartialEq`: Lua's raw equality
//! compares integers and floats by their mathematical value and long strings
//! by content, so it needs the heap ([`Heap::raw_equal`](crate::heap::Heap::raw_equal)).

mod object;
mod string;

// #37 uses `Continuation` and `KStatus` through `object`.
pub(crate) use object::{
    CallInfo, ConstHash, Continuation, FastFn, FrameCont, HookState, KStatus, LuaFunction,
    LuaProto, Payload, ProtoData, RustClosure, RustFn, RustFunction, RustUpvals, Thread,
    ThreadInner, ThreadStatus, Upvals, Upvalue, Userdata, cist, hook,
};
pub(crate) use string::{LuaString, MAX_SHORT_LEN, StringKind, hash_bytes};

use crate::heap::{Gc, GcRef};
use crate::table::Table;

/// A Lua value. The explicit discriminants are also the compact table tags
/// (`table/array.rs` reconstructs this native representation after validation).
#[derive(Debug, Clone, Copy, Default, zerocopy::TryFromBytes)]
#[repr(u64)]
pub(crate) enum Value {
    #[default]
    Nil = 0,
    Boolean(bool) = 1,
    Integer(i64) = 2,
    Float(f64) = 3,
    /// A light userdata (`LUA_TLIGHTUSERDATA`): an opaque identity
    /// compared by value. The port has no pointers to hand out; the only
    /// light userdata are the upvalue identities of `debug.upvalueid`
    /// (#15). Placed before heap variants so all collectable variants are
    /// contiguous.
    #[cfg_attr(not(feature = "lib-debug"), allow(dead_code))]
    LightUserdata(u64) = 4,
    String(Gc<LuaString>) = 5,
    Table(Gc<Table>) = 6,
    LuaFunction(Gc<LuaFunction>) = 7,
    RustFunction(Gc<RustFunction>) = 8,
    // Userdata are created by the libraries with `State::new_userdata` (#45).
    #[allow(dead_code)]
    Userdata(Gc<Userdata>) = 9,
    Thread(Gc<Thread>) = 10,
}

/// The basic type names (`luaT_typenames_`), indexed by [`Value::type_index`].
pub(crate) const TYPE_NAMES: [&str; 8] = [
    "nil", "boolean", "number", "string", "table", "function", "userdata", "thread",
];

impl Value {
    /// Whether the value is `nil`.
    #[inline]
    pub(crate) fn is_nil(self) -> bool {
        matches!(self, Value::Nil)
    }

    /// The index of [`type_name`](Self::type_name) in [`TYPE_NAMES`].
    #[inline]
    pub(crate) fn type_index(self) -> usize {
        match self {
            Value::Nil => 0,
            Value::Boolean(_) => 1,
            Value::Integer(_) | Value::Float(_) => 2,
            Value::String(_) => 3,
            Value::Table(_) => 4,
            Value::LuaFunction(_) | Value::RustFunction(_) => 5,
            Value::Userdata(_) | Value::LightUserdata(_) => 6,
            Value::Thread(_) => 7,
        }
    }

    /// The name of the value's type, as `type` returns it.
    #[inline]
    pub(crate) fn type_name(self) -> &'static str {
        match self {
            Value::Nil => "nil",
            Value::Boolean(_) => "boolean",
            Value::Integer(_) | Value::Float(_) => "number",
            Value::String(_) => "string",
            Value::Table(_) => "table",
            Value::LuaFunction(_) | Value::RustFunction(_) => "function",
            Value::Userdata(_) | Value::LightUserdata(_) => "userdata",
            Value::Thread(_) => "thread",
        }
    }

    /// The heap object the value refers to, if any.
    #[inline(always)]
    pub(crate) fn gc_ref(self) -> Option<GcRef> {
        match self {
            Value::Nil
            | Value::Boolean(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::LightUserdata(_) => None,
            Value::String(h) => Some(GcRef::String(h)),
            Value::Table(h) => Some(GcRef::Table(h)),
            Value::LuaFunction(h) => Some(GcRef::LuaFunction(h)),
            Value::RustFunction(h) => Some(GcRef::RustFunction(h)),
            Value::Userdata(h) => Some(GcRef::Userdata(h)),
            Value::Thread(h) => Some(GcRef::Thread(h)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heap::Heap;

    #[test]
    fn value_is_at_most_16_bytes() {
        assert!(size_of::<Value>() <= 16, "{}", size_of::<Value>());
    }

    #[test]
    fn type_names() {
        let mut heap = Heap::default();
        let cases = [
            (Value::Nil, "nil"),
            (Value::Boolean(false), "boolean"),
            (Value::Integer(1), "number"),
            (Value::Float(1.5), "number"),
            (Value::String(heap.new_string(b"s")), "string"),
            (Value::Table(heap.alloc(Table::default())), "table"),
            (
                Value::LuaFunction(LuaFunction::alloc_for_tests(&mut heap)),
                "function",
            ),
            (
                Value::RustFunction(heap.alloc(RustFunction::default())),
                "function",
            ),
            (Value::Userdata(heap.alloc(Userdata::default())), "userdata"),
            (Value::Thread(heap.alloc(Thread::default())), "thread"),
        ];
        for (value, name) in cases {
            assert_eq!(value.type_name(), name, "{value:?}");
        }
    }

    #[test]
    fn gc_ref_only_for_heap_values() {
        let mut heap = Heap::default();
        assert_eq!(Value::Nil.gc_ref(), None);
        assert_eq!(Value::Boolean(true).gc_ref(), None);
        assert_eq!(Value::Integer(0).gc_ref(), None);
        assert_eq!(Value::Float(0.0).gc_ref(), None);
        let t = heap.alloc(Table::default());
        assert_eq!(Value::Table(t).gc_ref(), Some(GcRef::Table(t)));
    }

    #[test]
    fn default_is_nil() {
        assert!(matches!(Value::default(), Value::Nil));
    }
}
