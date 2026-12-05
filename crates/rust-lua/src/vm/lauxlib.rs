//! The parts of `lauxlib.c` that the standard libraries share (#10):
//! argument checks, metafield access, `luaL_tolstring`, subtables,
//! `luaL_requiref`, the warning system and helpers for table access.
//!
//! The userdata helpers (`luaL_newmetatable`, `luaL_setmetatable`,
//! `luaL_testudata`/`luaL_checkudata`, `lua_newuserdatauv` and the user
//! value accessors) are here too, for the io library (#13) and the debug
//! library (#15). The error-producing parts (`luaL_error`, `luaL_argerror`,
//! `luaL_typeerror`, `luaL_optinteger`) live in [`builtins`](super::builtins),
//! next to the VM primitives that use them.

use alloc::boxed::Box;
use alloc::vec::Vec;

use super::debug::as_number;
use super::{LuaError, State, ValueRef};
use crate::heap::{Gc, StaleHandle};
use crate::number::{F2I, Number, float_to_int, push_number, str_to_num_coerce};
use crate::table::Table;
use crate::value::{LuaString, Payload, RustFn, RustFunction, Userdata, Value};

impl State {
    // ------------------------------------------------------------------
    // Argument checks (`luaL_check*` and `luaL_opt*`)
    // ------------------------------------------------------------------

    /// Whether argument `arg` is absent (`lua_isnone`).
    pub(crate) fn arg_missing(&self, arg: usize) -> bool {
        arg > self.arg_count()
    }

    /// Argument `arg` must be present (`luaL_checkany`).
    pub(crate) fn check_any(&mut self, arg: usize) -> Result<(), LuaError> {
        if self.arg_missing(arg) {
            Err(self.arg_error(arg, b"value expected"))
        } else {
            Ok(())
        }
    }

    /// Argument `arg` as a table (`luaL_checktype`).
    pub(crate) fn check_table(&mut self, arg: usize) -> Result<Gc<Table>, LuaError> {
        match self.arg(arg) {
            Value::Table(t) if !self.arg_missing(arg) => Ok(t),
            _ => Err(self.type_error(arg, "table")),
        }
    }

    /// Argument `arg` as a string, converting numbers (`luaL_checkstring`).
    /// The bytes are copied, so the caller can allocate afterwards.
    pub(crate) fn check_string(&mut self, arg: usize) -> Result<Vec<u8>, LuaError> {
        if self.arg_missing(arg) {
            return Err(self.type_error(arg, "string"));
        }
        match self.arg(arg) {
            Value::String(s) => Ok(self.heap.get(s)?.as_bytes().to_vec()),
            v => match as_number(v) {
                Some(n) => {
                    let mut buf = Vec::new();
                    push_number(&mut buf, n);
                    Ok(buf)
                }
                None => Err(self.type_error(arg, "string")),
            },
        }
    }

    /// Argument `arg` as a string, or `default` if it is absent or `nil`
    /// (`luaL_optstring`).
    pub(crate) fn opt_string(
        &mut self,
        arg: usize,
        default: Option<&[u8]>,
    ) -> Result<Option<Vec<u8>>, LuaError> {
        if self.arg_missing(arg) || self.arg(arg).is_nil() {
            Ok(default.map(<[u8]>::to_vec))
        } else {
            self.check_string(arg).map(Some)
        }
    }

    /// Argument `arg` as an integer (`luaL_checkinteger`). Numeric strings
    /// and floats with an integral value convert; a float without one is
    /// the reference error.
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn check_integer(&mut self, arg: usize) -> Result<i64, LuaError> {
        let v = self.arg(arg);
        if let Value::Integer(i) = v {
            return Ok(i);
        }
        self.check_integer_fallback(arg, v)
    }

    #[cold]
    fn check_integer_fallback(&mut self, arg: usize, v: Value) -> Result<i64, LuaError> {
        if self.arg_missing(arg) || v.is_nil() {
            return Err(self.type_error(arg, "number"));
        }
        self.opt_integer(arg, 0)
    }

    /// The value `v` as a number, converting numeric strings
    /// (`lua_tonumberx`).
    pub(crate) fn tonumberx(&self, v: Value) -> Result<Option<Number>, LuaError> {
        Ok(match v {
            Value::String(s) => str_to_num_coerce(self.heap.get(s)?.as_bytes()),
            _ => as_number(v),
        })
    }

    /// The value `v` as an integer (`lua_tointegerx`): integers, floats
    /// with an integral value, and numeric strings with one.
    pub(crate) fn tointegerx(&self, v: Value) -> Result<Option<i64>, LuaError> {
        Ok(match self.tonumberx(v)? {
            Some(Number::Int(i)) => Some(i),
            Some(Number::Float(f)) => float_to_int(f, F2I::Exact),
            None => None,
        })
    }

    /// Argument `arg` as a float (`luaL_checknumber`): numbers and numeric
    /// strings convert, anything else is the type error.
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn check_number(&mut self, arg: usize) -> Result<f64, LuaError> {
        let v = self.arg(arg);
        match v {
            Value::Float(f) => Ok(f),
            Value::Integer(i) => Ok(i as f64),
            _ => self.check_number_fallback(arg, v),
        }
    }

    #[cold]
    fn check_number_fallback(&mut self, arg: usize, v: Value) -> Result<f64, LuaError> {
        if self.arg_missing(arg) {
            return Err(self.type_error(arg, "number"));
        }
        let n = self.tonumberx(v)?;
        match n {
            Some(Number::Int(i)) => Ok(i as f64),
            Some(Number::Float(f)) => Ok(f),
            None => Err(self.type_error(arg, "number")),
        }
    }

    /// Argument `arg` as a float, `default` if it is absent or `nil`
    /// (`luaL_optnumber`).
    pub(crate) fn opt_number(&mut self, arg: usize, default: f64) -> Result<f64, LuaError> {
        if self.arg(arg).is_nil() {
            Ok(default)
        } else {
            self.check_number(arg)
        }
    }

    /// Argument `arg` as one of `options` (`luaL_checkoption`): the index
    /// of the match, or `invalid option '<name>'`.
    pub(crate) fn check_option(
        &mut self,
        arg: usize,
        default: Option<&str>,
        options: &[&str],
    ) -> Result<usize, LuaError> {
        let name = match default {
            Some(default) => self
                .opt_string(arg, Some(default.as_bytes()))?
                .unwrap_or_default(),
            None => self.check_string(arg)?,
        };
        if let Some(i) = options.iter().position(|o| o.as_bytes() == name) {
            return Ok(i);
        }
        let mut msg = b"invalid option '".to_vec();
        msg.extend_from_slice(&name);
        msg.push(b'\'');
        Err(self.arg_error(arg, &msg))
    }

    /// Argument `arg` must satisfy `condition`, else the type error for
    /// `tname` (`luaL_argexpected`).
    pub(crate) fn argexpected(
        &mut self,
        condition: bool,
        arg: usize,
        tname: &str,
    ) -> Result<(), LuaError> {
        if condition {
            Ok(())
        } else {
            Err(self.type_error(arg, tname))
        }
    }

    // ------------------------------------------------------------------
    // Metafields and `luaL_tolstring`
    // ------------------------------------------------------------------

    /// The value of the metafield `name` of `v`, if its metatable has one
    /// (`luaL_getmetafield`).
    pub(crate) fn get_metafield(
        &mut self,
        v: Value,
        name: &str,
    ) -> Result<Option<Value>, LuaError> {
        let Some(mt) = self.metatable(v)? else {
            return Ok(None);
        };
        let key = Value::String(self.heap.new_string(name.as_bytes()));
        let value = self.heap.table_get(mt, key)?;
        Ok((!value.is_nil()).then_some(value))
    }

    /// Appends `v` as `luaL_tolstring` shows it: through `__tostring` if
    /// the value has one (which must return a string), else the text of
    /// numbers, strings, booleans and `nil`, and `type: 0x…` for the other
    /// values, using `__name` when the metatable has a string one.
    pub(crate) fn push_tostring(&mut self, buf: &mut Vec<u8>, v: Value) -> Result<(), LuaError> {
        if let Some(tm) = self.get_metafield(v, "__tostring")? {
            let top = self.thread.top;
            self.check_stack(2)?;
            self.thread.stack[top] = tm;
            self.thread.stack[top + 1] = v;
            self.thread.top = top + 2;
            self.call_noyield(top, 1)?;
            let result = self.thread.stack[top];
            self.thread.top = top;
            match result {
                Value::String(s) => {
                    buf.extend_from_slice(self.heap.get(s)?.as_bytes());
                    return Ok(());
                }
                Value::Integer(_) | Value::Float(_) => {
                    // `lua_isstring` accepts numbers; `lua_tolstring` formats.
                    if let Some(n) = as_number(result) {
                        push_number(buf, n);
                        return Ok(());
                    }
                    unreachable!("a number converts to a number")
                }
                _ => return Err(self.l_error(b"'__tostring' must return a string")),
            }
        }
        self.push_tostring_default(buf, v)
    }

    /// The non-re-entrant part of `luaL_tolstring`. Keep its formatting
    /// temporaries off the Rust stack during `__tostring` calls, including
    /// in Rust 1.85 debug builds at the `LUAI_MAXCCALLS` limit.
    fn push_tostring_default(&mut self, buf: &mut Vec<u8>, v: Value) -> Result<(), LuaError> {
        if let Some(n) = as_number(v) {
            push_number(buf, n);
            return Ok(());
        }
        match v {
            Value::Nil => {
                buf.extend_from_slice(b"nil");
                return Ok(());
            }
            Value::Boolean(b) => {
                buf.extend_from_slice(if b { b"true" } else { b"false" });
                return Ok(());
            }
            Value::String(s) => {
                buf.extend_from_slice(self.heap.get(s)?.as_bytes());
                return Ok(());
            }
            _ => {}
        }
        let id = self.object_id(v);
        let kind = match self.get_metafield(v, "__name")? {
            Some(Value::String(name)) => self.heap.get(name)?.as_bytes().to_vec(),
            _ => v.type_name().as_bytes().to_vec(),
        };
        buf.extend_from_slice(&kind);
        buf.extend_from_slice(alloc::format!(": 0x{id:014x}").as_bytes());
        Ok(())
    }

    /// The identity of object `v` that `luaL_tolstring` shows as its
    /// address (`%p`). A handle's slot and generation identify the object
    /// as long as it lives; the kind keeps objects of different kinds
    /// apart. A light userdata is its "pointer"; other values give 0.
    pub(crate) fn object_id(&self, v: Value) -> u64 {
        let (index, generation, kind) = match v {
            Value::Table(h) => (h.index(), h.generation(), 1),
            Value::LuaFunction(h) => (h.index(), h.generation(), 2),
            Value::RustFunction(h) => (h.index(), h.generation(), 3),
            Value::Userdata(h) => (h.index(), h.generation(), 4),
            Value::Thread(h) => (h.index(), h.generation(), 5),
            Value::LightUserdata(p) => return p,
            _ => return 0,
        };
        (u64::from(generation) << 36) | (kind << 32) | u64::from(index)
    }

    // ------------------------------------------------------------------
    // Table helpers
    // ------------------------------------------------------------------

    /// `t[key]` with `__index` metamethods (`lua_geti`/`lua_getfield`).
    #[inline]
    pub(crate) fn get_index(&mut self, t: Value, key: Value) -> Result<Value, LuaError> {
        if let Value::Table(h) = t {
            let v = self.heap.table_get(h, key)?;
            if !v.is_nil() {
                return Ok(v);
            }
        }
        self.finish_get(t, ValueRef::Other, key, None)
    }

    /// `t[k]` for an integer key `k` with `__index` metamethods (`lua_geti`).
    #[inline]
    pub(crate) fn get_i(&mut self, t: Value, k: i64) -> Result<Value, LuaError> {
        if let Value::Table(h) = t {
            let v = self.heap.table_get_int(h, k)?;
            if !v.is_nil() {
                return Ok(v);
            }
        }
        self.finish_get(t, ValueRef::Other, Value::Integer(k), None)
    }

    /// `t[key] = v` with `__newindex` metamethods (`lua_seti`,
    /// `lua_setfield`): an existing field is set directly, anything else
    /// goes through `luaV_finishset`.
    #[inline]
    pub(crate) fn set_index(&mut self, t: Value, key: Value, v: Value) -> Result<(), LuaError> {
        if let Value::Table(h) = t {
            if self.heap.table_set_existing(h, key, None, v)? {
                return Ok(());
            }
        }
        self.finish_set(t, ValueRef::Other, key, v, None)
    }

    /// `t[k] = v` for an integer key `k` with `__newindex` metamethods
    /// (`lua_seti`).
    #[inline]
    pub(crate) fn set_i(&mut self, t: Value, k: i64, v: Value) -> Result<(), LuaError> {
        if let Value::Table(h) = t {
            if self.heap.table_set_int_existing(h, k, v)? {
                return Ok(());
            }
        }
        self.finish_set(t, ValueRef::Other, Value::Integer(k), v, None)
    }

    /// The length of `v` as an integer, with `__len` (`luaL_len`): a
    /// length that is not an integer (nor a string or float with an
    /// integral value) is an error.
    pub(crate) fn len_of(&mut self, v: Value) -> Result<i64, LuaError> {
        let n = self.obj_len(v, ValueRef::Other)?;
        match self.tointegerx(n)? {
            Some(n) => Ok(n),
            None => Err(self.l_error(b"object length is not an integer")),
        }
    }

    /// The value of `t[name]` without metamethods.
    pub(crate) fn raw_get_str(&mut self, t: Gc<Table>, name: &str) -> Result<Value, LuaError> {
        let key = Value::String(self.heap.new_string(name.as_bytes()));
        Ok(self.heap.table_get(t, key)?)
    }

    /// `t[name] = value` without metamethods.
    pub(crate) fn raw_set_str(
        &mut self,
        t: Gc<Table>,
        name: &str,
        value: Value,
    ) -> Result<(), LuaError> {
        let key = Value::String(self.heap.new_string(name.as_bytes()));
        self.table_set(t, key, value)
    }

    /// `t[name]`, creating the subtable if the field is not a table
    /// (`luaL_getsubtable`). Returns the subtable.
    pub(crate) fn get_subtable(&mut self, t: Gc<Table>, name: &str) -> Result<Gc<Table>, LuaError> {
        if let Value::Table(sub) = self.raw_get_str(t, name)? {
            return Ok(sub);
        }
        let sub = self.heap.alloc(Table::new());
        self.raw_set_str(t, name, Value::Table(sub))?;
        Ok(sub)
    }

    /// The table of loaded modules (`registry._LOADED`), created if absent.
    pub(crate) fn loaded_table(&mut self) -> Result<Gc<Table>, LuaError> {
        self.get_subtable(self.registry, "_LOADED")
    }

    /// The table of preloaded modules (`registry._PRELOAD`), created if
    /// absent.
    pub(crate) fn preload_table(&mut self) -> Result<Gc<Table>, LuaError> {
        self.get_subtable(self.registry, "_PRELOAD")
    }

    /// `package.loaded[name] = value`, creating the table if needed.
    pub(crate) fn set_loaded(&mut self, name: &str, value: Value) -> Result<(), LuaError> {
        let loaded = self.loaded_table()?;
        self.raw_set_str(loaded, name, value)
    }

    /// Sets the global `name` (a raw set, as `lua_setglobal`).
    pub(crate) fn set_global(&mut self, name: &str, value: Value) -> Result<(), LuaError> {
        let globals = self.globals;
        self.raw_set_str(globals, name, value)
    }

    /// A table with the functions `funcs` (`luaL_newlib`).
    pub(crate) fn new_lib_table(
        &mut self,
        funcs: &[(&str, RustFn)],
    ) -> Result<Gc<Table>, LuaError> {
        let lib = self.heap.alloc(Table::with_capacity(0, funcs.len()));
        for &(name, func) in funcs {
            let f = self.heap.alloc(RustFunction::new(func));
            self.raw_set_str(lib, name, Value::RustFunction(f))?;
        }
        Ok(lib)
    }

    /// A Rust function with `upvalues` (`lua_pushcclosure`).
    pub(crate) fn new_rust_function(&mut self, func: RustFn, upvalues: Vec<Value>) -> Value {
        let f = self.heap.alloc(RustFunction {
            func,
            upvalues: upvalues.into_boxed_slice().into(),
            closure: None,
        });
        Value::RustFunction(f)
    }

    /// The new string value for `bytes`.
    pub(crate) fn new_string(&mut self, bytes: &[u8]) -> Value {
        Value::String(self.heap.new_string(bytes))
    }

    // ------------------------------------------------------------------
    // Userdata and registered metatables (`lua_newuserdatauv`,
    // `luaL_newmetatable`/`luaL_setmetatable`, `luaL_testudata`/
    // `luaL_checkudata` and `lua_(get|set)iuservalue`)
    // ------------------------------------------------------------------

    /// A new userdata with a `payload` and `nuvalue` user values, all
    /// starting `nil` (`lua_newuserdatauv`). The caller registers its
    /// metatable (with [`new_metatable`](Self::new_metatable) and
    /// [`set_registered_metatable`](Self::set_registered_metatable)) and
    /// pushes the userdata.
    pub(crate) fn new_userdata(
        &mut self,
        payload: Option<Box<dyn Payload>>,
        nuvalue: usize,
    ) -> Gc<Userdata> {
        self.heap.alloc(Userdata {
            metatable: None,
            user_values: alloc::vec![Value::Nil; nuvalue].into_boxed_slice(),
            payload,
        })
    }

    /// The metatable registered as `tname` in the registry
    /// (`registry[tname]`, the lookup of `luaL_getmetatable`), or `None`
    /// if there is none.
    pub(crate) fn registered_metatable(
        &mut self,
        tname: &str,
    ) -> Result<Option<Gc<Table>>, LuaError> {
        Ok(match self.raw_get_str(self.registry, tname)? {
            Value::Table(mt) => Some(mt),
            _ => None,
        })
    }

    /// The metatable named `tname`, creating and registering it if the name
    /// is not in use yet (`luaL_newmetatable`), as `registry[tname]`. The
    /// new one gets `__name = tname`, which `luaL_tolstring` and
    /// [`State::obj_type_name`](super::debug) use as the type's name.
    /// `Ok(true)` with the new metatable, `Ok(false)` with the one already
    /// registered.
    ///
    /// Unlike `luaL_newmetatable`, a registry entry under `tname` that is
    /// not a table (Lua code can store one through `debug.getregistry`) is
    /// replaced: the reference returns 0 and leaves it, and its library
    /// then fails using a non-table as the metatable.
    pub(crate) fn new_metatable(&mut self, tname: &str) -> Result<(bool, Gc<Table>), LuaError> {
        if let Some(mt) = self.registered_metatable(tname)? {
            return Ok((false, mt));
        }
        let mt = self.heap.alloc(Table::new());
        let name = self.string_value(tname.as_bytes());
        self.raw_set_str(mt, "__name", name)?;
        self.raw_set_str(self.registry, tname, Value::Table(mt))?;
        Ok((true, mt))
    }

    /// Sets the metatable registered as `tname` on the table or userdata
    /// `obj` (`luaL_setmetatable`), with the barrier and the `__gc`
    /// finalizer check. An unregistered `tname` removes the metatable, as
    /// the reference does.
    pub(crate) fn set_registered_metatable(
        &mut self,
        obj: Value,
        tname: &str,
    ) -> Result<(), LuaError> {
        let mt = self.registered_metatable(tname)?;
        if !self.heap.set_metatable(obj, mt)? {
            return Err(self.l_error(b"table or userdata expected"));
        }
        if let Some(r) = obj.gc_ref() {
            self.heap.check_finalizer(r, mt);
        }
        Ok(())
    }

    /// Argument `arg` as a userdata whose metatable is the one registered
    /// as `tname` (`luaL_testudata`): `None` for absent arguments and for
    /// userdata with another (or no) metatable.
    pub(crate) fn test_udata(
        &mut self,
        arg: usize,
        tname: &str,
    ) -> Result<Option<Gc<Userdata>>, LuaError> {
        if self.arg_missing(arg) {
            return Ok(None);
        }
        let Value::Userdata(u) = self.arg(arg) else {
            return Ok(None);
        };
        let registered = self.registered_metatable(tname)?;
        let mt = self.heap.get(u)?.metatable;
        Ok(registered
            .and_then(|registered| mt.filter(|m| *m == registered))
            .map(|_| u))
    }

    /// Argument `arg` as a userdata of the registered type `tname`
    /// (`luaL_checkudata`), or the type error for it (`<tname> expected,
    /// got ...`, naming the argument's `__name` type as the reference does).
    pub(crate) fn check_udata(
        &mut self,
        arg: usize,
        tname: &str,
    ) -> Result<Gc<Userdata>, LuaError> {
        match self.test_udata(arg, tname)? {
            Some(u) => Ok(u),
            None => Err(self.type_error(arg, tname)),
        }
    }

    /// The payload of userdata `u` as a `T` (`luaL_testudata`'s type check
    /// against the port's typed payloads), or `None` if there is no
    /// payload or it is another type. The payload holds no Lua values, so
    /// no write barriers are needed.
    pub(crate) fn userdata_payload<T: Payload>(
        &self,
        u: Gc<Userdata>,
    ) -> Result<Option<&T>, StaleHandle> {
        self.heap.userdata_payload(u)
    }

    /// Runs `f` on the payload of userdata `u` as a `&mut T`, or returns
    /// `None` if there is no payload or it is another type. A change of the
    /// payload's size is counted by the heap
    /// ([`Heap::userdata_payload_mut`](crate::heap::Heap::userdata_payload_mut)).
    pub(crate) fn userdata_payload_mut<T: Payload, R>(
        &mut self,
        u: Gc<Userdata>,
        f: impl FnOnce(&mut T) -> R,
    ) -> Result<Option<R>, StaleHandle> {
        self.heap.userdata_payload_mut(u, f)
    }

    /// The user value `n` (from 1) of userdata `u` (`lua_getiuservalue`
    /// without the stack), or `None` if `u` has no user value `n` (the
    /// reference's `LUA_TNONE`).
    pub(crate) fn user_value(
        &self,
        u: Gc<Userdata>,
        n: usize,
    ) -> Result<Option<Value>, StaleHandle> {
        self.heap.user_value(u, n)
    }

    /// Sets user value `n` (from 1) of userdata `u` to `value`
    /// (`lua_setiuservalue`), with the forward barrier. `false` if `u` has
    /// no user value `n`.
    pub(crate) fn set_user_value(
        &mut self,
        u: Gc<Userdata>,
        n: usize,
        value: Value,
    ) -> Result<bool, StaleHandle> {
        self.heap.set_user_value(u, n, value)
    }

    // ------------------------------------------------------------------
    // Warnings (`lua_warning` and `luaL_warn`)
    // ------------------------------------------------------------------

    /// Emits a warning (`lua_warning`), handling the `@on`/`@off` control
    /// messages and the `tocont` continuation flag like the reference's
    /// `warnfon`/`warnfcont`.
    pub(crate) fn warn(&mut self, message: &[u8], tocont: bool) {
        // `checkcontrol` runs only in `warnfon`/`warnfoff`: a control
        // message is recognized at the start of a warning, never in the
        // middle of a continuation (`warnfcont` writes it as text).
        if !tocont && !self.warning_cont && message.first() == Some(&b'@') {
            match &message[1..] {
                b"off" => {
                    self.warnings_on = false;
                    self.warning_cont = false;
                    return;
                }
                b"on" => {
                    self.warnings_on = true;
                    self.warning_cont = false;
                    return;
                }
                _ => return,
            }
        }
        if !self.warnings_on {
            return;
        }
        if !self.warning_cont {
            self.warn_output.write(b"Lua warning: ");
        }
        self.warn_output.write(message);
        if tocont {
            self.warning_cont = true;
        } else {
            self.warn_output.write(b"\n");
            self.warning_cont = false;
        }
    }

    /// A string value for `s`.
    #[inline]
    pub(crate) fn string_value(&mut self, s: &[u8]) -> Value {
        Value::String(self.heap.new_string(s))
    }

    /// A string value taking ownership of `s` (avoids copying long strings).
    #[inline]
    pub(crate) fn string_value_owned(&mut self, s: Vec<u8>) -> Value {
        Value::String(self.heap.new_string_owned(s))
    }

    /// The bytes of the string `s`, or the stale message.
    pub(crate) fn string_bytes(&self, s: Gc<LuaString>) -> Result<Vec<u8>, LuaError> {
        Ok(self.heap.get(s)?.as_bytes().to_vec())
    }

    /// A "random" seed (`luaL_makeseed`). The reference mixes the time
    /// with the address of a local variable. With `std` this takes a new
    /// randomly keyed hasher, so every call differs; without `std`, which
    /// has no source of randomness, it mixes the state's hash seed with
    /// the bytes in use, which changes as the program runs.
    pub(crate) fn make_seed(&self) -> u32 {
        #[cfg(feature = "std")]
        let seed = {
            use std::hash::BuildHasher;
            std::collections::hash_map::RandomState::new().hash_one(self.heap.total_bytes())
        };
        #[cfg(not(feature = "std"))]
        let seed = self.heap.seed() ^ (self.heap.total_bytes() as u64).rotate_left(29);
        (seed ^ (seed >> 32)) as u32
    }
}

/// Whether `v` is true (`lua_toboolean`).
pub(crate) fn truthy(v: Value) -> bool {
    !super::execute::is_false(v)
}
