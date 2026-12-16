//! The public Lua values: [`Value`], [`Table`], [`Function`] and [`AnyUserData`].

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::heap::Gc;
use crate::number::{Number, push_number};
use crate::table::{Table as HeapTable, TableError};
use crate::value::Value as RawValue;
use crate::vm::{RootId, RustRoots, State};

use super::convert::{FromLuaMulti, IntoLua, IntoLuaMulti};
use super::error::Error;
use super::userdata::AnyUserData;
use super::{FromLua, Lua};

/// A Lua value.
///
/// Values are owned and stay valid as long as the [`Lua`] state, also while
/// the garbage collector runs: tables, functions and userdata keep themselves
/// rooted. A value from another state is rejected with
/// [`ErrorKind::Conversion`](crate::ErrorKind::Conversion) when it is used.
///
/// String values are byte strings (`Vec<u8>`/`&[u8]` become them); they are
/// not required to be UTF-8.
///
/// ```
/// use rust_lua::{Lua, Value};
///
/// let mut lua = Lua::new();
/// let value = lua.load("return 42").eval::<Value>().unwrap();
/// assert_eq!(value, Value::Integer(42));
/// assert_eq!(value.type_name(), "number");
/// ```
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Value {
    /// `nil`.
    Nil,
    /// A boolean.
    Boolean(bool),
    /// An integer (`i64`).
    Integer(i64),
    /// A float (`f64`).
    Float(f64),
    /// A byte string.
    String(Rc<[u8]>),
    /// A table.
    Table(Table),
    /// A Lua or Rust function.
    Function(Function),
    /// A full userdata.
    Userdata(AnyUserData),
    /// A Lua thread (coroutine).
    ///
    /// ```
    /// use rust_lua::{Lua, Value};
    ///
    /// let mut lua = Lua::new();
    /// let value: Value = lua.eval("return coroutine.create(function() end)").unwrap();
    /// assert!(value.as_thread().is_some());
    /// assert_eq!(value.type_name(), "thread");
    /// ```
    Thread(Thread),
    /// A light userdata pointer (`lua_pushlightuserdata`).
    ///
    /// ```
    /// use rust_lua::Value;
    ///
    /// assert_eq!(Value::LightUserdata(42).type_name(), "userdata");
    /// assert_eq!(Value::LightUserdata(42).to_string(), "userdata");
    /// ```
    LightUserdata(u64),
}

impl Value {
    /// The name of the value's type, as Lua's `type` returns it.
    ///
    /// ```
    /// use rust_lua::Value;
    ///
    /// assert_eq!(Value::Integer(1).type_name(), "number");
    /// assert_eq!(Value::Nil.to_string(), "nil");
    /// ```
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Nil => "nil",
            Value::Boolean(_) => "boolean",
            Value::Integer(_) | Value::Float(_) => "number",
            Value::String(_) => "string",
            Value::Table(_) => "table",
            Value::Function(_) => "function",
            Value::Userdata(_) | Value::LightUserdata(_) => "userdata",
            Value::Thread(_) => "thread",
        }
    }

    /// Whether the value is `nil`.
    ///
    /// ```
    /// use rust_lua::Value;
    ///
    /// assert!(Value::Nil.is_nil());
    /// assert!(!Value::Boolean(false).is_nil());
    /// ```
    pub fn is_nil(&self) -> bool {
        matches!(self, Value::Nil)
    }

    /// The bytes of a string value.
    ///
    /// ```
    /// use rust_lua::Value;
    ///
    /// assert_eq!(Value::String(vec![b'a'].into()).as_bytes(), Some(&b"a"[..]));
    /// assert_eq!(Value::Integer(1).as_bytes(), None);
    /// ```
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Value::String(bytes) => Some(bytes),
            _ => None,
        }
    }

    /// The value as a string, if it is a string with valid UTF-8.
    ///
    /// ```
    /// use rust_lua::Value;
    ///
    /// assert_eq!(Value::String("text".as_bytes().into()).as_str(), Some("text"));
    /// assert_eq!(Value::String(vec![255].into()).as_str(), None);
    /// ```
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(bytes) => core::str::from_utf8(bytes).ok(),
            _ => None,
        }
    }

    /// The table, if the value is a table.
    ///
    /// ```
    /// use rust_lua::{Lua, Value};
    ///
    /// let mut lua = Lua::new();
    /// let value = lua.create_table().to_value();
    /// assert!(value.as_table().is_some());
    /// assert!(Value::Nil.as_table().is_none());
    /// ```
    pub fn as_table(&self) -> Option<Table> {
        match self {
            Value::Table(table) => Some(table.clone()),
            _ => None,
        }
    }

    /// The function, if the value is a function.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// let value = lua.create_function(|()| Ok(1i64)).to_value();
    /// assert!(value.as_function().is_some());
    /// ```
    pub fn as_function(&self) -> Option<Function> {
        match self {
            Value::Function(function) => Some(function.clone()),
            _ => None,
        }
    }

    /// The userdata, if the value is a full userdata.
    ///
    /// ```
    /// use rust_lua::{Lua, UserData, Value};
    ///
    /// struct Item;
    /// impl UserData for Item {}
    ///
    /// let mut lua = Lua::new();
    /// let value = lua.create_userdata(Item).to_value();
    /// assert!(value.as_userdata().is_some());
    /// assert!(Value::Nil.as_userdata().is_none());
    /// ```
    pub fn as_userdata(&self) -> Option<AnyUserData> {
        match self {
            Value::Userdata(userdata) => Some(userdata.clone()),
            _ => None,
        }
    }

    /// The thread, if the value is a Lua thread (coroutine).
    ///
    /// ```
    /// use rust_lua::{Lua, Value};
    ///
    /// let mut lua = Lua::new();
    /// let value: Value = lua.eval("return coroutine.create(function() end)").unwrap();
    /// assert!(value.as_thread().is_some());
    /// assert!(Value::Nil.as_thread().is_none());
    /// ```
    pub fn as_thread(&self) -> Option<Thread> {
        match self {
            Value::Thread(thread) => Some(thread.clone()),
            _ => None,
        }
    }
}

impl fmt::Display for Value {
    /// Prints the value without metamethods, like `tostring` does for
    /// primitive values. Tables, functions and userdata have no address here:
    /// use [`Lua::to_string`](crate::Lua::to_string) for the `tostring` text.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Nil => f.write_str("nil"),
            Value::Boolean(value) => write!(f, "{value}"),
            Value::Integer(value) => write!(f, "{value}"),
            Value::Float(value) => {
                let mut buf = Vec::new();
                push_number(&mut buf, Number::Float(*value));
                f.write_str(&String::from_utf8_lossy(&buf))
            }
            Value::String(bytes) => f.write_str(&String::from_utf8_lossy(bytes)),
            Value::Table(_) => f.write_str("table"),
            Value::Function(_) => f.write_str("function"),
            Value::Userdata(_) | Value::LightUserdata(_) => f.write_str("userdata"),
            Value::Thread(_) => f.write_str("thread"),
        }
    }
}

impl PartialEq for Value {
    /// Compares primitives by value and strings by content. Tables, functions
    /// and userdata compare by identity within one state; values from
    /// different states are never equal. Use
    /// [`Table::equals`](crate::Table::equals),
    /// [`AnyUserData::equals`](crate::AnyUserData::equals) or Lua's `==` for
    /// reference equality.
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::Nil, Value::Nil) => true,
            (Value::Boolean(a), Value::Boolean(b)) => a == b,
            (Value::Integer(a), Value::Integer(b)) => a == b,
            (Value::Float(a), Value::Float(b)) => a == b,
            (Value::Integer(a), Value::Float(b)) | (Value::Float(b), Value::Integer(a)) => {
                crate::number::num_eq(Number::Int(*a), Number::Float(*b))
            }
            (Value::String(a), Value::String(b)) => a == b,
            (Value::Table(a), Value::Table(b)) => a.same(b),
            (Value::Function(a), Value::Function(b)) => a.same(b),
            (Value::Userdata(a), Value::Userdata(b)) => a.same(b),
            (Value::Thread(a), Value::Thread(b)) => a.same(b),
            (Value::LightUserdata(a), Value::LightUserdata(b)) => a == b,
            _ => false,
        }
    }
}

/// A rooted Lua table.
///
/// A table kept in Rust stays alive across collections; clone it to keep
/// another reference. Reading and writing uses the raw operations
/// (`rawget`/`rawset`): metamethods are not called.
///
/// ```
/// use rust_lua::{Lua, Table};
///
/// let mut lua = Lua::new();
/// let table: Table = lua.create_table();
/// table.set(&mut lua, "answer", 42).unwrap();
/// assert_eq!(table.get::<i64>(&mut lua, "answer").unwrap(), 42);
/// assert_eq!(table.length(&lua).unwrap(), 0);
/// ```
#[derive(Debug)]
pub struct Table {
    inner: RawValue,
    roots: RustRoots,
    root: RootId,
}

impl Table {
    /// A table value with a root in `roots`.
    pub(crate) fn from_raw(roots: &RustRoots, inner: RawValue) -> Table {
        debug_assert!(matches!(inner, RawValue::Table(_)));
        Table {
            inner,
            roots: roots.clone(),
            root: roots.add(inner),
        }
    }

    /// Checks that the table belongs to `lua`'s state.
    pub(crate) fn check_lua(&self, lua: &Lua) -> Result<(), Error> {
        if self.roots.same(&lua.roots) {
            Ok(())
        } else {
            Err(Error::conversion(
                "cannot use a table from a different Lua state",
            ))
        }
    }

    pub(super) fn handle(&self, lua: &Lua) -> Result<Gc<HeapTable>, Error> {
        self.check_lua(lua)?;
        match self.inner {
            RawValue::Table(handle) => Ok(handle),
            _ => Err(Error::conversion("the value is not a table")),
        }
    }

    /// The value `table[key]`, converted to `T` (`rawget`).
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// let table = lua.create_table();
    /// table.set(&mut lua, "answer", 42).unwrap();
    /// assert_eq!(table.get::<i64>(&mut lua, "answer").unwrap(), 42);
    /// ```
    pub fn get<T: FromLua>(&self, lua: &mut Lua, key: impl IntoLua) -> Result<T, Error> {
        let handle = self.handle(lua)?;
        let key = raw_key(lua, key)?;
        let value = lua
            .state
            .heap
            .table_get(handle, key)
            .map_err(|_| stale_table())?;
        let value = from_raw(&lua.state, &lua.roots, value)?;
        T::from_lua(value)
    }

    /// Sets `table[key] = value` (`rawset`). Assigning `nil` removes the
    /// field.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// let table = lua.create_table();
    /// table.set(&mut lua, "answer", 42).unwrap();
    /// assert_eq!(table.get::<i64>(&mut lua, "answer").unwrap(), 42);
    /// ```
    pub fn set(&self, lua: &mut Lua, key: impl IntoLua, value: impl IntoLua) -> Result<(), Error> {
        let handle = self.handle(lua)?;
        let key = raw_key(lua, key)?;
        let value = value.into_lua()?;
        let value = into_raw(&mut lua.state, &lua.roots, value)?;
        lua.state
            .table_set(handle, key, value)
            .map_err(|error| Error::from_lua(&mut lua.state, error))
    }

    /// The border of the table (`#table` without metamethods).
    ///
    /// ```
    /// use rust_lua::{Lua, Table};
    ///
    /// let mut lua = Lua::new();
    /// let table: Table = lua.eval("return {1, 2, 3}").unwrap();
    /// assert_eq!(table.length(&lua).unwrap(), 3);
    /// ```
    pub fn length(&self, lua: &Lua) -> Result<i64, Error> {
        let handle = self.handle(lua)?;
        lua.state.heap.table_len(handle).map_err(|_| stale_table())
    }

    /// The value `table[key]` without metamethods, converted to `T`
    /// (`lua_rawget`). Unlike [`get`](Table::get), a `nil` or NaN key is not
    /// an error: such a key is never present, so the value is `nil`.
    ///
    /// ```
    /// use rust_lua::{Lua, Table, Value};
    ///
    /// let mut lua = Lua::new();
    /// let table: Table = lua
    ///     .eval("return setmetatable({a = 1}, {__index = {b = 2}})")
    ///     .unwrap();
    /// assert_eq!(table.raw_get::<i64>(&mut lua, "a").unwrap(), 1);
    /// assert_eq!(table.raw_get::<Value>(&mut lua, "b").unwrap(), Value::Nil);
    /// assert_eq!(table.raw_get::<Value>(&mut lua, Value::Nil).unwrap(), Value::Nil);
    /// ```
    pub fn raw_get<T: FromLua>(&self, lua: &mut Lua, key: impl IntoLua) -> Result<T, Error> {
        let handle = self.handle(lua)?;
        let key = key.into_lua()?;
        let key = into_raw(&mut lua.state, &lua.roots, key)?;
        let value = lua
            .state
            .heap
            .table_get(handle, key)
            .map_err(|_| stale_table())?;
        let value = from_raw(&lua.state, &lua.roots, value)?;
        T::from_lua(value)
    }

    /// The entry after `key` in traversal order, without metamethods
    /// (`lua_next`). [`Value::Nil`] starts the traversal and `Ok(None)` ends
    /// it. As in the reference, the order is unspecified and fields may be
    /// assigned or cleared during a traversal, but not added.
    ///
    /// A key that is not in the table fails with the reference's
    /// `invalid key to 'next'`, an [`ErrorKind::Runtime`] error.
    ///
    /// [`ErrorKind::Runtime`]: crate::ErrorKind::Runtime
    /// [`ErrorKind::Conversion`]: crate::ErrorKind::Conversion
    ///
    /// ```
    /// use rust_lua::{Lua, Table, Value};
    ///
    /// let mut lua = Lua::new();
    /// let table: Table = lua.eval("return {10, 20}").unwrap();
    ///
    /// let mut key = Value::Nil;
    /// let mut sum = 0;
    /// while let Some((next_key, value)) = table.next(&mut lua, key).unwrap() {
    ///     if let Value::Integer(value) = value {
    ///         sum += value;
    ///     }
    ///     key = next_key;
    /// }
    /// assert_eq!(sum, 30);
    ///
    /// let missing = Value::String("missing".as_bytes().into());
    /// let error = table.next(&mut lua, missing).unwrap_err();
    /// assert_eq!(error.message(), "invalid key to 'next'");
    /// ```
    pub fn next(&self, lua: &mut Lua, key: Value) -> Result<Option<(Value, Value)>, Error> {
        let handle = self.handle(lua)?;
        let key = into_raw(&mut lua.state, &lua.roots, key)?;
        match raw_next(lua, handle, key)? {
            Some((key, value)) => Ok(Some((
                from_raw(&lua.state, &lua.roots, key)?,
                from_raw(&lua.state, &lua.roots, value)?,
            ))),
            None => Ok(None),
        }
    }

    /// Every entry of the table in traversal order, without metamethods
    /// (`lua_next` in a loop): `__pairs` is not called.
    ///
    /// ```
    /// use rust_lua::{Lua, Table, Value};
    ///
    /// let mut lua = Lua::new();
    /// let table: Table = lua.eval("return {'a', 'b'}").unwrap();
    /// let entries = table.pairs(&mut lua).unwrap();
    /// assert_eq!(entries.len(), 2);
    /// assert_eq!(entries[0].0, Value::Integer(1));
    /// assert_eq!(entries[1].1.as_str(), Some("b"));
    /// ```
    pub fn pairs(&self, lua: &mut Lua) -> Result<Vec<(Value, Value)>, Error> {
        let handle = self.handle(lua)?;
        let mut entries = Vec::new();
        let mut key = RawValue::Nil;
        // Nothing here reaches a safe point, so the raw values stay valid.
        while let Some((next_key, value)) = raw_next(lua, handle, key)? {
            entries.push((
                from_raw(&lua.state, &lua.roots, next_key)?,
                from_raw(&lua.state, &lua.roots, value)?,
            ));
            key = next_key;
        }
        Ok(entries)
    }

    /// The table's metatable, if it has one (`lua_getmetatable`).
    ///
    /// ```
    /// use rust_lua::{Lua, Table};
    ///
    /// let mut lua = Lua::new();
    /// let table: Table = lua.eval("return setmetatable({}, {x = 1})").unwrap();
    /// let metatable = table.metatable(&lua).unwrap().unwrap();
    /// assert_eq!(metatable.get::<i64>(&mut lua, "x").unwrap(), 1);
    /// assert!(lua.create_table().metatable(&lua).unwrap().is_none());
    /// ```
    pub fn metatable(&self, lua: &Lua) -> Result<Option<Table>, Error> {
        let handle = self.handle(lua)?;
        let table = lua.state.heap.get(handle).map_err(|_| stale_table())?;
        Ok(table
            .metatable()
            .map(|metatable| Table::from_raw(&lua.roots, RawValue::Table(metatable))))
    }

    /// The value as a [`Value`].
    ///
    /// ```
    /// use rust_lua::{Lua, Value};
    ///
    /// let mut lua = Lua::new();
    /// let value: Value = lua.create_table().to_value();
    /// assert_eq!(value.type_name(), "table");
    /// ```
    pub fn to_value(&self) -> Value {
        Value::Table(self.clone())
    }

    /// Whether two handles refer to the same table in the same state.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// let table = lua.create_table();
    /// assert!(!table.equals(&lua.globals()));
    /// assert!(table.equals(&table.clone()));
    /// ```
    pub fn equals(&self, other: &Table) -> bool {
        self.same(other)
    }

    fn same(&self, other: &Table) -> bool {
        match (self.inner, other.inner) {
            (RawValue::Table(left), RawValue::Table(right)) => {
                self.roots.same(&other.roots) && left == right
            }
            _ => false,
        }
    }
}

impl Clone for Table {
    fn clone(&self) -> Table {
        Table {
            inner: self.inner,
            roots: self.roots.clone(),
            root: self.roots.add(self.inner),
        }
    }
}

impl Drop for Table {
    fn drop(&mut self) {
        self.roots.remove(self.root);
    }
}

impl From<Table> for Value {
    fn from(table: Table) -> Value {
        Value::Table(table)
    }
}

/// A rooted Lua function.
///
/// ```
/// use rust_lua::Lua;
///
/// let mut lua = Lua::new();
/// let function = lua.load("return function(a, b) return a + b end")
///     .eval::<rust_lua::Function>()
///     .unwrap();
/// assert_eq!(function.call::<i64>(&mut lua, (2, 3)).unwrap(), 5);
/// ```
#[derive(Debug)]
pub struct Function {
    inner: RawValue,
    roots: RustRoots,
    root: RootId,
}

impl Function {
    /// A function value with a root in `roots`.
    pub(crate) fn from_raw(roots: &RustRoots, inner: RawValue) -> Function {
        debug_assert!(matches!(
            inner,
            RawValue::LuaFunction(_) | RawValue::RustFunction(_)
        ));
        Function {
            inner,
            roots: roots.clone(),
            root: roots.add(inner),
        }
    }

    /// The raw value, after checking that it belongs to `lua`.
    pub(crate) fn raw(&self, lua: &Lua) -> Result<RawValue, Error> {
        self.check_lua(lua)?;
        Ok(self.inner)
    }

    /// Checks that the function belongs to `lua`'s state.
    pub(crate) fn check_lua(&self, lua: &Lua) -> Result<(), Error> {
        if self.roots.same(&lua.roots) {
            Ok(())
        } else {
            Err(Error::conversion(
                "cannot use a function from a different Lua state",
            ))
        }
    }

    /// Calls the function with `args` and converts its results to `R`.
    ///
    /// Use a tuple to pass or receive several values (`()` for none, a
    /// single type for one). A runtime error comes with a traceback.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// let join = lua.load("return function(a, b) return a .. b end")
    ///     .eval::<rust_lua::Function>()
    ///     .unwrap();
    /// let (result,): (String,) = join.call(&mut lua, ("a", "b")).unwrap();
    /// assert_eq!(result, "ab");
    /// ```
    pub fn call<R: FromLuaMulti>(
        &self,
        lua: &mut Lua,
        args: impl IntoLuaMulti,
    ) -> Result<R, Error> {
        let function = self.raw(lua)?;
        let args = args.into_lua_multi()?;
        let mut raw_args = Vec::with_capacity(args.len());
        for arg in args {
            raw_args.push(into_raw(&mut lua.state, &lua.roots, arg)?);
        }
        let results = lua
            .state
            .call_function_traced(function, &raw_args)
            .map_err(|error| Error::from_lua(&mut lua.state, error))?;
        let mut values = Vec::with_capacity(results.len());
        for result in results {
            values.push(from_raw(&lua.state, &lua.roots, result)?);
        }
        R::from_lua_multi(values)
    }

    /// Calls the function the way the standalone interpreter runs a chunk
    /// (`docall` in `lua.c`): from a `[C]` frame that stands in for
    /// `pmain`, in a protected call whose message handler adds a traceback
    /// (`msghandler`). A traceback therefore ends with `[C]: in ?`, as
    /// `lua5.5` prints it, and an error object with `__tostring` is the
    /// message, without a traceback.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// let chunk = lua.load("return 1 + 1").into_function().unwrap();
    /// assert_eq!(chunk.call_main::<i64>(&mut lua, ()).unwrap(), 2);
    ///
    /// let chunk = lua.load("error('boom')").into_function().unwrap();
    /// let error = chunk.call_main::<()>(&mut lua, ()).unwrap_err();
    /// assert_eq!(error.message(), "string:1: boom");
    /// assert!(error.traceback().unwrap().ends_with("\t[C]: in ?"));
    /// ```
    pub fn call_main<R: FromLuaMulti>(
        &self,
        lua: &mut Lua,
        args: impl IntoLuaMulti,
    ) -> Result<R, Error> {
        let function = self.raw(lua)?;
        let args = args.into_lua_multi()?;
        let mut upvalues = Vec::with_capacity(args.len() + 1);
        upvalues.push(function);
        for arg in args {
            upvalues.push(into_raw(&mut lua.state, &lua.roots, arg)?);
        }
        let main = lua.state.new_rust_function(super::main_function, upvalues);
        let results = lua
            .state
            .call_function(main, &[RawValue::Nil, RawValue::Nil])
            .map_err(|error| Error::from_lua(&mut lua.state, error))?;
        let mut values = Vec::with_capacity(results.len());
        for result in results {
            values.push(from_raw(&lua.state, &lua.roots, result)?);
        }
        R::from_lua_multi(values)
    }

    /// The value as a [`Value`].
    ///
    /// ```
    /// use rust_lua::{Lua, Value};
    ///
    /// let mut lua = Lua::new();
    /// let value: Value = lua.create_function(|()| Ok(1i64)).to_value();
    /// assert_eq!(value.type_name(), "function");
    /// ```
    pub fn to_value(&self) -> Value {
        Value::Function(self.clone())
    }

    fn same(&self, other: &Function) -> bool {
        if !self.roots.same(&other.roots) {
            return false;
        }
        match (self.inner, other.inner) {
            (RawValue::LuaFunction(left), RawValue::LuaFunction(right)) => left == right,
            (RawValue::RustFunction(left), RawValue::RustFunction(right)) => left == right,
            _ => false,
        }
    }
}

impl Clone for Function {
    fn clone(&self) -> Function {
        Function {
            inner: self.inner,
            roots: self.roots.clone(),
            root: self.roots.add(self.inner),
        }
    }
}

impl Drop for Function {
    fn drop(&mut self) {
        self.roots.remove(self.root);
    }
}

impl From<Function> for Value {
    fn from(function: Function) -> Value {
        Value::Function(function)
    }
}

/// A rooted Lua thread (coroutine).
///
/// ```
/// use rust_lua::{Lua, Value};
///
/// let mut lua = Lua::new();
/// let value: Value = lua.eval("return coroutine.create(function() end)").unwrap();
/// let thread = value.as_thread().unwrap();
/// assert_eq!(value.type_name(), "thread");
/// assert!(thread.equals(&thread));
/// ```
#[derive(Debug)]
pub struct Thread {
    inner: RawValue,
    roots: RustRoots,
    root: RootId,
}

impl Thread {
    /// A thread value with a root in `roots`.
    pub(crate) fn from_raw(roots: &RustRoots, inner: RawValue) -> Thread {
        debug_assert!(matches!(inner, RawValue::Thread(_)));
        Thread {
            inner,
            roots: roots.clone(),
            root: roots.add(inner),
        }
    }

    /// Whether two handles refer to the same thread in the same state.
    ///
    /// ```
    /// use rust_lua::{Lua, Value};
    ///
    /// let mut lua = Lua::new();
    /// let value: Value = lua.eval("return coroutine.create(function() end)").unwrap();
    /// let thread = value.as_thread().unwrap();
    /// assert!(thread.equals(&thread));
    /// ```
    pub fn equals(&self, other: &Thread) -> bool {
        self.same(other)
    }

    /// The value as a [`Value`].
    ///
    /// ```
    /// use rust_lua::{Lua, Value};
    ///
    /// let mut lua = Lua::new();
    /// let value: Value = lua.eval("return coroutine.create(function() end)").unwrap();
    /// let thread = value.as_thread().unwrap();
    /// assert_eq!(thread.to_value().type_name(), "thread");
    /// ```
    pub fn to_value(&self) -> Value {
        Value::Thread(self.clone())
    }

    fn same(&self, other: &Thread) -> bool {
        match (self.inner, other.inner) {
            (RawValue::Thread(left), RawValue::Thread(right)) => {
                self.roots.same(&other.roots) && left == right
            }
            _ => false,
        }
    }
}

impl Clone for Thread {
    fn clone(&self) -> Thread {
        Thread {
            inner: self.inner,
            roots: self.roots.clone(),
            root: self.roots.add(self.inner),
        }
    }
}

impl Drop for Thread {
    fn drop(&mut self) {
        self.roots.remove(self.root);
    }
}

impl From<Thread> for Value {
    fn from(thread: Thread) -> Value {
        Value::Thread(thread)
    }
}

/// Converts an internal value to a public one, rooting it if it is a heap
/// object.
pub(super) fn from_raw(state: &State, roots: &RustRoots, value: RawValue) -> Result<Value, Error> {
    Ok(match value {
        RawValue::Nil => Value::Nil,
        RawValue::Boolean(value) => Value::Boolean(value),
        RawValue::Integer(value) => Value::Integer(value),
        RawValue::Float(value) => Value::Float(value),
        RawValue::String(handle) => {
            let string = state
                .heap
                .get(handle)
                .map_err(|_| Error::conversion("the string handle is stale"))?;
            Value::String(Rc::from(string.as_bytes()))
        }
        RawValue::Table(_) => Value::Table(Table::from_raw(roots, value)),
        RawValue::LuaFunction(_) | RawValue::RustFunction(_) => {
            Value::Function(Function::from_raw(roots, value))
        }
        RawValue::Userdata(_) => Value::Userdata(AnyUserData::from_raw(roots, value)),
        RawValue::Thread(_) => Value::Thread(Thread::from_raw(roots, value)),
        RawValue::LightUserdata(value) => Value::LightUserdata(value),
    })
}

/// Converts a public value to an internal one, after checking that it
/// belongs to the state.
pub(super) fn into_raw(
    state: &mut State,
    roots: &RustRoots,
    value: Value,
) -> Result<RawValue, Error> {
    Ok(match value {
        Value::Nil => RawValue::Nil,
        Value::Boolean(value) => RawValue::Boolean(value),
        Value::Integer(value) => RawValue::Integer(value),
        Value::Float(value) => RawValue::Float(value),
        Value::String(bytes) => RawValue::String(state.heap.new_string(&bytes)),
        Value::Table(table) => {
            if !table.roots.same(roots) {
                return Err(Error::conversion(
                    "cannot use a table from a different Lua state",
                ));
            }
            table.inner
        }
        Value::Function(function) => {
            if !function.roots.same(roots) {
                return Err(Error::conversion(
                    "cannot use a function from a different Lua state",
                ));
            }
            function.inner
        }
        Value::Userdata(userdata) => {
            if !userdata.same_roots(roots) {
                return Err(Error::conversion(
                    "cannot use a userdata from a different Lua state",
                ));
            }
            userdata.inner()
        }
        Value::Thread(thread) => {
            if !thread.roots.same(roots) {
                return Err(Error::conversion(
                    "cannot use a thread from a different Lua state",
                ));
            }
            thread.inner
        }
        Value::LightUserdata(value) => RawValue::LightUserdata(value),
    })
}

/// The error for a table handle whose object has been freed.
fn stale_table() -> Error {
    Error::conversion("the table handle is stale")
}

/// The raw entry after `key` (`lua_next`, through `luaH_next`).
fn raw_next(
    lua: &Lua,
    handle: Gc<HeapTable>,
    key: RawValue,
) -> Result<Option<(RawValue, RawValue)>, Error> {
    lua.state
        .heap
        .table_next(handle, key)
        .map_err(|error| match error {
            TableError::Stale => stale_table(),
            error => Error::runtime(error.message()),
        })
}

/// Converts a key and rejects `nil` and NaN, which a table cannot index.
fn raw_key(lua: &mut Lua, key: impl IntoLua) -> Result<RawValue, Error> {
    let key = key.into_lua()?;
    let key = into_raw(&mut lua.state, &lua.roots, key)?;
    match key {
        RawValue::Nil => Err(Error::conversion("table index is nil")),
        RawValue::Float(value) if value.is_nan() => Err(Error::conversion("table index is NaN")),
        key => Ok(key),
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "compiler")]
    use alloc::vec;

    use super::*;
    use crate::ErrorKind;

    #[cfg(feature = "compiler")]
    fn string(text: &str) -> Value {
        Value::String(text.as_bytes().into())
    }

    /// Walks the table with [`Table::next`].
    #[cfg(feature = "compiler")]
    fn walk(lua: &mut Lua, table: &Table) -> Vec<(Value, Value)> {
        let mut entries = Vec::new();
        let mut key = Value::Nil;
        while let Some((next_key, value)) = table.next(lua, key).unwrap() {
            key = next_key.clone();
            entries.push((next_key, value));
        }
        entries
    }

    #[cfg(feature = "compiler")]
    #[test]
    fn next_walks_the_array_part_in_order() {
        let mut lua = Lua::new();
        let table: Table = lua.eval("return {10, 20, 30}").unwrap();
        let expected = vec![
            (Value::Integer(1), Value::Integer(10)),
            (Value::Integer(2), Value::Integer(20)),
            (Value::Integer(3), Value::Integer(30)),
        ];
        assert_eq!(walk(&mut lua, &table), expected);
        assert_eq!(table.pairs(&mut lua).unwrap(), expected);
    }

    #[cfg(feature = "compiler")]
    #[test]
    fn next_walks_the_hash_part() {
        let mut lua = Lua::new();
        let long = "k".repeat(64);
        let source = alloc::format!("return {{a = 1, [2.5] = 2, [true] = 3, {long} = 4}}");
        let table: Table = lua.eval(source.as_str()).unwrap();
        let entries = walk(&mut lua, &table);
        assert_eq!(entries, table.pairs(&mut lua).unwrap());
        assert_eq!(entries.len(), 4);
        for (key, value) in [
            (string("a"), 1),
            (Value::Float(2.5), 2),
            (Value::Boolean(true), 3),
            (string(&long), 4),
        ] {
            assert!(entries.contains(&(key, Value::Integer(value))));
        }
    }

    #[cfg(feature = "compiler")]
    #[test]
    fn next_skips_holes_and_cleared_fields() {
        let mut lua = Lua::new();
        let table: Table = lua
            .eval("local t = {1, nil, 3, a = 1, b = 2}; t.a = nil; return t")
            .unwrap();
        let entries = walk(&mut lua, &table);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0], (Value::Integer(1), Value::Integer(1)));
        assert_eq!(entries[1], (Value::Integer(3), Value::Integer(3)));
        assert_eq!(entries[2], (string("b"), Value::Integer(2)));
    }

    #[cfg(feature = "compiler")]
    #[test]
    fn next_allows_clearing_during_a_traversal() {
        let mut lua = Lua::new();
        let table: Table = lua.eval("return {a = 1, b = 2, c = 3}").unwrap();
        let mut key = Value::Nil;
        let mut seen = 0;
        while let Some((next_key, _)) = table.next(&mut lua, key).unwrap() {
            table.set(&mut lua, next_key.clone(), Value::Nil).unwrap();
            key = next_key;
            seen += 1;
        }
        assert_eq!(seen, 3);
        assert!(table.pairs(&mut lua).unwrap().is_empty());
    }

    #[test]
    fn next_on_an_empty_table_ends_at_once() {
        let mut lua = Lua::new();
        let table = lua.create_table();
        assert!(table.next(&mut lua, Value::Nil).unwrap().is_none());
        assert!(table.pairs(&mut lua).unwrap().is_empty());
    }

    #[cfg(feature = "compiler")]
    #[test]
    fn next_rejects_a_key_that_is_not_in_the_table() {
        let mut lua = Lua::new();
        let table: Table = lua.eval("return {1, 2}").unwrap();
        // `next` does not normalize keys: the float 1.0 is not the integer 1.
        for key in [
            string("x"),
            Value::Integer(5),
            Value::Float(f64::NAN),
            Value::Float(1.0),
        ] {
            let error = table.next(&mut lua, key).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Runtime);
            assert_eq!(error.message(), "invalid key to 'next'");
        }
    }

    #[cfg(feature = "compiler")]
    #[test]
    fn pairs_ignores_the_pairs_metamethod() {
        let mut lua = Lua::new();
        let table: Table = lua
            .eval("return setmetatable({1}, {__pairs = function() error('called') end})")
            .unwrap();
        let entries = table.pairs(&mut lua).unwrap();
        assert_eq!(entries, vec![(Value::Integer(1), Value::Integer(1))]);
    }

    #[cfg(all(feature = "compiler", feature = "lib-coroutine"))]
    #[test]
    fn traversal_represents_threads_and_light_userdata() {
        let mut lua = Lua::new();
        let table: Table = lua
            .eval("return {coroutine.create(function() end)}")
            .unwrap();
        let entries = table.pairs(&mut lua).unwrap();
        assert_eq!(entries.len(), 1);
        assert!(matches!(entries[0].1, Value::Thread(_)));
        assert_eq!(entries[0].1.type_name(), "thread");
        let (next_key, _) = table.next(&mut lua, Value::Nil).unwrap().unwrap();
        assert_eq!(next_key, Value::Integer(1));

        let light_table: Table = lua
            .eval("local x = 1; local function f() return x end; return {debug.upvalueid(f, 1)}")
            .unwrap();
        let entries = light_table.pairs(&mut lua).unwrap();
        assert_eq!(entries.len(), 1);
        assert!(matches!(entries[0].1, Value::LightUserdata(_)));
        assert_eq!(entries[0].1.type_name(), "userdata");
    }

    #[cfg(feature = "compiler")]
    #[test]
    fn raw_get_skips_metamethods_and_accepts_any_key() {
        let mut lua = Lua::new();
        let table: Table = lua
            .eval("return setmetatable({5}, {__index = function() return 1 end})")
            .unwrap();
        assert_eq!(table.raw_get::<i64>(&mut lua, 1).unwrap(), 5);
        assert_eq!(table.raw_get::<i64>(&mut lua, 1.0).unwrap(), 5);
        for key in [string("x"), Value::Nil, Value::Float(f64::NAN)] {
            assert_eq!(table.raw_get::<Value>(&mut lua, key).unwrap(), Value::Nil);
        }
    }

    #[cfg(feature = "compiler")]
    #[test]
    fn metatable_returns_a_rooted_table() {
        let mut lua = Lua::new();
        let table: Table = lua.eval("return setmetatable({}, {x = 1})").unwrap();
        let metatable = table.metatable(&lua).unwrap().unwrap();
        lua.collect_garbage();
        assert_eq!(metatable.get::<i64>(&mut lua, "x").unwrap(), 1);
        assert!(metatable.metatable(&lua).unwrap().is_none());
    }

    #[test]
    fn a_table_from_another_state_is_rejected() {
        let mut lua = Lua::new();
        let other = Lua::new().create_table();
        for error in [
            other.next(&mut lua, Value::Nil).unwrap_err(),
            other.pairs(&mut lua).unwrap_err(),
            other.raw_get::<Value>(&mut lua, 1).unwrap_err(),
            other.metatable(&lua).unwrap_err(),
        ] {
            assert_eq!(error.kind(), ErrorKind::Conversion);
        }
    }

    #[test]
    fn a_stale_handle_is_an_error() {
        let mut lua = Lua::new();
        let table = lua.create_table();
        let inner = table.inner;
        drop(table);
        lua.collect_garbage();
        let stale = Table::from_raw(&lua.roots, inner);
        for error in [
            stale.next(&mut lua, Value::Nil).unwrap_err(),
            stale.pairs(&mut lua).unwrap_err(),
            stale.raw_get::<Value>(&mut lua, 1).unwrap_err(),
            stale.metatable(&lua).unwrap_err(),
        ] {
            assert_eq!(error.kind(), ErrorKind::Conversion);
            assert_eq!(error.message(), "the table handle is stale");
        }
    }
}
