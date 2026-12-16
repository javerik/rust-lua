//! Public userdata: exposing Rust types with methods and metatables to Lua.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::any::TypeId;
use core::fmt;
use core::marker::PhantomData;

use crate::heap::Gc;
use crate::table::Table as HeapTable;
use crate::value::{
    Payload, RustClosure, RustFunction, RustUpvals, Userdata as HeapUserdata, Value as RawValue,
};
use crate::vm::{LuaError, RootId, RustRoots, State};

use super::convert::{FromLuaMulti, IntoLuaMulti};
use super::error::Error;
use super::value::{self, Table, Value};
use super::{Lua, no_body};

/// Private payload wrapper around a public [`UserData`] value.
///
/// Wrapping `T` keeps public userdata payloads distinct from the VM's own
/// internal userdata payloads (such as `io`'s files) even if Lua hands one of
/// those to Rust as an [`AnyUserData`].
struct UserDataPayload<T>(T);

impl<T: 'static> Payload for UserDataPayload<T> {}

/// A Rust type that can be handed to Lua as a userdata with methods and
/// metamethods.
///
/// Create an instance with [`Lua::create_userdata`]. The first time a type `T`
/// is created in a [`Lua`] state, the state builds one metatable for `T` by
/// calling [`add_methods`](Self::add_methods) and caches it per [`TypeId`] for
/// every subsequent instance of `T` in that state.
///
/// The type's Lua name (`__name` in the metatable, used in `tostring` and
/// argument-type error messages) defaults to the short name of `Self` from
/// [`core::any::type_name`]; override [`type_name`](Self::type_name) to supply
/// a custom name.
///
/// ```
/// use rust_lua::{Lua, UserData, UserDataMethods};
///
/// struct Counter(i64);
///
/// impl UserData for Counter {
///     fn add_methods(methods: &mut UserDataMethods<Self>) {
///         methods.add_method("get", |this, ()| Ok(this.0));
///         methods.add_method_mut("add", |this, n: i64| {
///             this.0 += n;
///             Ok(this.0)
///         });
///     }
/// }
///
/// let mut lua = Lua::new();
/// let counter = lua.create_userdata(Counter(10));
/// lua.set_global("counter", counter).unwrap();
/// assert_eq!(lua.eval::<i64>("return counter:add(5)").unwrap(), 15);
/// assert_eq!(lua.eval::<i64>("return counter:get()").unwrap(), 15);
/// ```
pub trait UserData: Sized {
    /// Registers methods, associated functions and metamethods on the
    /// metatable for `Self`.
    ///
    /// The default implementation registers nothing, which produces an opaque
    /// userdata handle that Rust can still inspect via
    /// [`AnyUserData::borrow`] and [`AnyUserData::borrow_mut`].
    ///
    /// ```
    /// use rust_lua::{Lua, UserData};
    ///
    /// struct Token(u32);
    /// impl UserData for Token {}
    ///
    /// let mut lua = Lua::new();
    /// let token = lua.create_userdata(Token(7));
    /// assert_eq!(token.borrow::<Token, _>(&lua, |t| t.0).unwrap(), 7);
    /// ```
    fn add_methods(methods: &mut UserDataMethods<Self>) {
        let _ = methods;
    }

    /// The Lua type name stored in the metatable's `__name` field.
    ///
    /// Used by `tostring` (unless `__tostring` is registered) and by argument
    /// type errors (`<name> expected, got ...`). Defaults to the short name
    /// of `Self` (the last path segment of [`core::any::type_name`]).
    ///
    /// ```
    /// use rust_lua::{Lua, UserData};
    ///
    /// struct MyPoint;
    /// impl UserData for MyPoint {
    ///     fn type_name() -> &'static str {
    ///         "Point"
    ///     }
    /// }
    ///
    /// assert_eq!(MyPoint::type_name(), "Point");
    /// let mut lua = Lua::new();
    /// let p = lua.create_userdata(MyPoint);
    /// lua.set_global("p", p).unwrap();
    /// let text: String = lua.eval("return tostring(p)").unwrap();
    /// assert!(text.starts_with("Point: 0x"));
    /// ```
    fn type_name() -> &'static str {
        short_type_name(core::any::type_name::<Self>())
    }
}

/// Collects methods, associated functions and metamethods for a [`UserData`]
/// type `T`.
///
/// Passed to [`UserData::add_methods`] once per Rust type per [`Lua`] state.
/// Methods and functions registered with [`add_method`](Self::add_method),
/// [`add_method_mut`](Self::add_method_mut) and
/// [`add_function`](Self::add_function) live in the metatable's `__index`
/// table; metamethods registered with
/// [`add_meta_method`](Self::add_meta_method),
/// [`add_meta_method_mut`](Self::add_meta_method_mut) and
/// [`add_meta_function`](Self::add_meta_function) live directly on the
/// metatable. If both methods and a custom `__index` metamethod are
/// registered, method lookup runs first and falls back to the custom `__index`.
///
/// ```
/// use rust_lua::{Lua, UserData, UserDataMethods};
///
/// struct Boxed(i64);
///
/// impl UserData for Boxed {
///     fn add_methods(methods: &mut UserDataMethods<Self>) {
///         methods.add_method("value", |this, ()| Ok(this.0));
///         methods.add_meta_method("__tostring", |this, ()| Ok(format!("Boxed({})", this.0)));
///     }
/// }
///
/// let mut lua = Lua::new();
/// let boxed = lua.create_userdata(Boxed(42));
/// lua.set_global("b", boxed).unwrap();
/// assert_eq!(lua.eval::<String>("return tostring(b)").unwrap(), "Boxed(42)");
/// assert_eq!(lua.eval::<i64>("return b:value()").unwrap(), 42);
/// ```
pub struct UserDataMethods<T> {
    roots: RustRoots,
    methods: Vec<(String, RustClosure)>,
    meta_methods: Vec<(String, RustClosure)>,
    _marker: PhantomData<fn() -> T>,
}

impl<T> fmt::Debug for UserDataMethods<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let method_names: Vec<&str> = self.methods.iter().map(|(n, _)| n.as_str()).collect();
        let meta_names: Vec<&str> = self.meta_methods.iter().map(|(n, _)| n.as_str()).collect();
        f.debug_struct("UserDataMethods")
            .field("methods", &method_names)
            .field("meta_methods", &meta_names)
            .finish()
    }
}

impl<T: UserData + 'static> UserDataMethods<T> {
    fn new(roots: RustRoots) -> Self {
        UserDataMethods {
            roots,
            methods: Vec::new(),
            meta_methods: Vec::new(),
            _marker: PhantomData,
        }
    }

    /// Registers an immutable method on `T`, taking `&T` as the first Lua
    /// argument (`self`) and converting any further arguments to `A`.
    ///
    /// Calling the method with a non-`T` first argument raises Lua's standard
    /// argument type error (`bad argument #1 to '<name>' (<TypeName> expected,
    /// got <actual>)`).
    ///
    /// ```
    /// use rust_lua::{Lua, UserData, UserDataMethods};
    ///
    /// struct Point { x: i64, y: i64 }
    ///
    /// impl UserData for Point {
    ///     fn add_methods(methods: &mut UserDataMethods<Self>) {
    ///         methods.add_method("sum", |this, ()| Ok(this.x + this.y));
    ///     }
    /// }
    ///
    /// let mut lua = Lua::new();
    /// let p = lua.create_userdata(Point { x: 3, y: 4 });
    /// lua.set_global("p", p).unwrap();
    /// assert_eq!(lua.eval::<i64>("return p:sum()").unwrap(), 7);
    /// ```
    pub fn add_method<A, R, F>(&mut self, name: impl Into<String>, callback: F)
    where
        A: FromLuaMulti,
        R: IntoLuaMulti,
        F: Fn(&T, A) -> Result<R, Error> + 'static,
    {
        let closure = make_method::<T, A, R, F>(self.roots.clone(), callback);
        self.methods.push((name.into(), closure));
    }

    /// Registers a mutable method on `T`, taking `&mut T` as the first Lua
    /// argument (`self`) and converting any further arguments to `A`.
    ///
    /// Calling the method with a non-`T` first argument raises Lua's standard
    /// argument type error (`bad argument #1 to '<name>' (<TypeName> expected,
    /// got <actual>)`).
    ///
    /// ```
    /// use rust_lua::{Lua, UserData, UserDataMethods};
    ///
    /// struct Acc(i64);
    ///
    /// impl UserData for Acc {
    ///     fn add_methods(methods: &mut UserDataMethods<Self>) {
    ///         methods.add_method_mut("inc", |this, n: i64| {
    ///             this.0 += n;
    ///             Ok(this.0)
    ///         });
    ///     }
    /// }
    ///
    /// let mut lua = Lua::new();
    /// let a = lua.create_userdata(Acc(1));
    /// lua.set_global("a", a).unwrap();
    /// assert_eq!(lua.eval::<i64>("return a:inc(4)").unwrap(), 5);
    /// ```
    pub fn add_method_mut<A, R, F>(&mut self, name: impl Into<String>, callback: F)
    where
        A: FromLuaMulti,
        R: IntoLuaMulti,
        F: Fn(&mut T, A) -> Result<R, Error> + 'static,
    {
        let closure = make_method_mut::<T, A, R, F>(self.roots.clone(), callback);
        self.methods.push((name.into(), closure));
    }

    /// Registers an associated function on `T`'s method table that does not
    /// require `self` as its first argument. All arguments are converted to `A`.
    ///
    /// ```
    /// use rust_lua::{Lua, UserData, UserDataMethods};
    ///
    /// struct Math;
    ///
    /// impl UserData for Math {
    ///     fn add_methods(methods: &mut UserDataMethods<Self>) {
    ///         methods.add_function("double", |n: i64| Ok(n * 2));
    ///     }
    /// }
    ///
    /// let mut lua = Lua::new();
    /// let m = lua.create_userdata(Math);
    /// lua.set_global("m", m).unwrap();
    /// assert_eq!(lua.eval::<i64>("return m.double(21)").unwrap(), 42);
    /// ```
    pub fn add_function<A, R, F>(&mut self, name: impl Into<String>, callback: F)
    where
        A: FromLuaMulti,
        R: IntoLuaMulti,
        F: Fn(A) -> Result<R, Error> + 'static,
    {
        let closure = make_function::<A, R, F>(self.roots.clone(), callback);
        self.methods.push((name.into(), closure));
    }

    /// Registers an immutable metamethod on `T`'s metatable (such as
    /// `"__tostring"`, `"__len"`, `"__add"`, `"__eq"`, `"__index"`, `"__call"`,
    /// or `"__gc"`).
    ///
    /// The first Lua argument must be a `T` userdata (borrowed as `&T`), and
    /// any remaining arguments are converted to `A`.
    ///
    /// ```
    /// use rust_lua::{Lua, UserData, UserDataMethods};
    ///
    /// struct Vec1(i64);
    ///
    /// impl UserData for Vec1 {
    ///     fn add_methods(methods: &mut UserDataMethods<Self>) {
    ///         methods.add_meta_method("__len", |this, ()| Ok(this.0));
    ///     }
    /// }
    ///
    /// let mut lua = Lua::new();
    /// let v = lua.create_userdata(Vec1(9));
    /// lua.set_global("v", v).unwrap();
    /// assert_eq!(lua.eval::<i64>("return #v").unwrap(), 9);
    /// ```
    pub fn add_meta_method<A, R, F>(&mut self, name: impl Into<String>, callback: F)
    where
        A: FromLuaMulti,
        R: IntoLuaMulti,
        F: Fn(&T, A) -> Result<R, Error> + 'static,
    {
        let closure = make_method::<T, A, R, F>(self.roots.clone(), callback);
        self.meta_methods.push((name.into(), closure));
    }

    /// Registers a mutable metamethod on `T`'s metatable (such as
    /// `"__newindex"`, `"__call"`, `"__close"`, or `"__gc"`).
    ///
    /// The first Lua argument must be a `T` userdata (borrowed as `&mut T`),
    /// and any remaining arguments are converted to `A`.
    ///
    /// ```
    /// use rust_lua::{Lua, UserData, UserDataMethods};
    ///
    /// struct Cell(i64);
    ///
    /// impl UserData for Cell {
    ///     fn add_methods(methods: &mut UserDataMethods<Self>) {
    ///         methods.add_method("get", |this, ()| Ok(this.0));
    ///         methods.add_meta_method_mut("__call", |this, n: i64| {
    ///             this.0 = n;
    ///             Ok(())
    ///         });
    ///     }
    /// }
    ///
    /// let mut lua = Lua::new();
    /// let c = lua.create_userdata(Cell(0));
    /// lua.set_global("c", c).unwrap();
    /// assert_eq!(lua.eval::<i64>("c(7) return c:get()").unwrap(), 7);
    /// ```
    pub fn add_meta_method_mut<A, R, F>(&mut self, name: impl Into<String>, callback: F)
    where
        A: FromLuaMulti,
        R: IntoLuaMulti,
        F: Fn(&mut T, A) -> Result<R, Error> + 'static,
    {
        let closure = make_method_mut::<T, A, R, F>(self.roots.clone(), callback);
        self.meta_methods.push((name.into(), closure));
    }

    /// Registers a metamethod function on `T`'s metatable without requiring the
    /// first argument to be `T` (useful for commutative binary metamethods such
    /// as `"__add"` or `"__mul"` when the userdata may appear on the right-hand
    /// side).
    ///
    /// ```
    /// use rust_lua::{Lua, UserData, UserDataMethods, Value};
    ///
    /// struct Tag;
    ///
    /// impl UserData for Tag {
    ///     fn add_methods(methods: &mut UserDataMethods<Self>) {
    ///         methods.add_meta_function("__add", |(a, b): (Value, Value)| {
    ///             Ok(format!("{}+{}", a.type_name(), b.type_name()))
    ///         });
    ///     }
    /// }
    ///
    /// let mut lua = Lua::new();
    /// let t = lua.create_userdata(Tag);
    /// lua.set_global("t", t).unwrap();
    /// assert_eq!(lua.eval::<String>("return 1 + t").unwrap(), "number+userdata");
    /// ```
    pub fn add_meta_function<A, R, F>(&mut self, name: impl Into<String>, callback: F)
    where
        A: FromLuaMulti,
        R: IntoLuaMulti,
        F: Fn(A) -> Result<R, Error> + 'static,
    {
        let closure = make_function::<A, R, F>(self.roots.clone(), callback);
        self.meta_methods.push((name.into(), closure));
    }
}

/// A rooted Lua full userdata.
///
/// Like [`Table`] and [`Function`](crate::Function), an `AnyUserData` keeps
/// its Lua object alive across garbage collections until every Rust handle is
/// dropped; clone it to keep another reference. Access the underlying Rust
/// value with closure-style [`borrow`](Self::borrow) and
/// [`borrow_mut`](Self::borrow_mut).
///
/// ```
/// use rust_lua::{AnyUserData, Lua, UserData};
///
/// struct Score(i64);
/// impl UserData for Score {}
///
/// let mut lua = Lua::new();
/// let ud: AnyUserData = lua.create_userdata(Score(10));
/// ud.borrow_mut::<Score, _>(&mut lua, |s| s.0 += 5).unwrap();
/// assert_eq!(ud.borrow::<Score, _>(&lua, |s| s.0).unwrap(), 15);
/// ```
#[derive(Debug)]
pub struct AnyUserData {
    inner: RawValue,
    roots: RustRoots,
    root: RootId,
}

impl AnyUserData {
    /// A userdata value with a root in `roots`.
    pub(crate) fn from_raw(roots: &RustRoots, inner: RawValue) -> AnyUserData {
        debug_assert!(matches!(inner, RawValue::Userdata(_)));
        AnyUserData {
            inner,
            roots: roots.clone(),
            root: roots.add(inner),
        }
    }

    pub(crate) fn inner(&self) -> RawValue {
        self.inner
    }

    pub(crate) fn same_roots(&self, roots: &RustRoots) -> bool {
        self.roots.same(roots)
    }

    /// Checks that the userdata belongs to `lua`'s state.
    pub(crate) fn check_lua(&self, lua: &Lua) -> Result<(), Error> {
        if self.roots.same(&lua.roots) {
            Ok(())
        } else {
            Err(Error::conversion(
                "cannot use a userdata from a different Lua state",
            ))
        }
    }

    fn handle(&self, lua: &Lua) -> Result<Gc<HeapUserdata>, Error> {
        self.check_lua(lua)?;
        match self.inner {
            RawValue::Userdata(handle) => Ok(handle),
            _ => Err(Error::conversion("the value is not a userdata")),
        }
    }

    /// Whether this userdata holds a Rust value of type `T`.
    ///
    /// Returns an [`ErrorKind::Conversion`](crate::ErrorKind::Conversion) error
    /// if the handle belongs to a different [`Lua`] state or is stale.
    ///
    /// ```
    /// use rust_lua::{Lua, UserData};
    ///
    /// struct A;
    /// struct B;
    /// impl UserData for A {}
    /// impl UserData for B {}
    ///
    /// let mut lua = Lua::new();
    /// let a = lua.create_userdata(A);
    /// assert!(a.is::<A>(&lua).unwrap());
    /// assert!(!a.is::<B>(&lua).unwrap());
    /// ```
    pub fn is<T: 'static>(&self, lua: &Lua) -> Result<bool, Error> {
        let handle = self.handle(lua)?;
        lua.state
            .userdata_payload::<UserDataPayload<T>>(handle)
            .map(|payload| payload.is_some())
            .map_err(|_| stale_userdata())
    }

    /// Borrows the userdata's Rust value of type `T` immutably for the
    /// duration of `f`.
    ///
    /// Fails with [`ErrorKind::Conversion`](crate::ErrorKind::Conversion) if
    /// the handle belongs to a different [`Lua`] state, is stale, or holds a
    /// different type.
    ///
    /// ```
    /// use rust_lua::{Lua, UserData};
    ///
    /// struct Point { x: i64, y: i64 }
    /// impl UserData for Point {}
    ///
    /// let mut lua = Lua::new();
    /// let p = lua.create_userdata(Point { x: 2, y: 3 });
    /// let sum = p.borrow::<Point, _>(&lua, |pt| pt.x + pt.y).unwrap();
    /// assert_eq!(sum, 5);
    /// ```
    pub fn borrow<T: 'static, R>(&self, lua: &Lua, f: impl FnOnce(&T) -> R) -> Result<R, Error> {
        let handle = self.handle(lua)?;
        let payload = lua
            .state
            .userdata_payload::<UserDataPayload<T>>(handle)
            .map_err(|_| stale_userdata())?;
        match payload {
            Some(payload) => Ok(f(&payload.0)),
            None => Err(wrong_userdata_type::<T>()),
        }
    }

    /// Borrows the userdata's Rust value of type `T` mutably for the duration
    /// of `f`, updating the heap's byte accounting afterwards.
    ///
    /// Fails with [`ErrorKind::Conversion`](crate::ErrorKind::Conversion) if
    /// the handle belongs to a different [`Lua`] state, is stale, or holds a
    /// different type.
    ///
    /// ```
    /// use rust_lua::{Lua, UserData};
    ///
    /// struct Counter(i64);
    /// impl UserData for Counter {}
    ///
    /// let mut lua = Lua::new();
    /// let c = lua.create_userdata(Counter(0));
    /// c.borrow_mut::<Counter, _>(&mut lua, |c| c.0 = 99).unwrap();
    /// assert_eq!(c.borrow::<Counter, _>(&lua, |c| c.0).unwrap(), 99);
    /// ```
    pub fn borrow_mut<T: 'static, R>(
        &self,
        lua: &mut Lua,
        f: impl FnOnce(&mut T) -> R,
    ) -> Result<R, Error> {
        let handle = self.handle(lua)?;
        let result = lua
            .state
            .userdata_payload_mut(handle, |payload: &mut UserDataPayload<T>| f(&mut payload.0))
            .map_err(|_| stale_userdata())?;
        result.ok_or_else(wrong_userdata_type::<T>)
    }

    /// The userdata's metatable, if it has one (`lua_getmetatable`).
    ///
    /// ```
    /// use rust_lua::{Lua, UserData};
    ///
    /// struct Item;
    /// impl UserData for Item {}
    ///
    /// let mut lua = Lua::new();
    /// let a = lua.create_userdata(Item);
    /// let b = lua.create_userdata(Item);
    /// let mt_a = a.metatable(&lua).unwrap().unwrap();
    /// let mt_b = b.metatable(&lua).unwrap().unwrap();
    /// assert!(mt_a.equals(&mt_b));
    /// assert_eq!(mt_a.get::<String>(&mut lua, "__name").unwrap(), "Item");
    /// ```
    pub fn metatable(&self, lua: &Lua) -> Result<Option<Table>, Error> {
        let handle = self.handle(lua)?;
        let ud = lua.state.heap.get(handle).map_err(|_| stale_userdata())?;
        Ok(ud
            .metatable
            .map(|metatable| Table::from_raw(&lua.roots, RawValue::Table(metatable))))
    }

    /// The userdata as a [`Value`].
    ///
    /// ```
    /// use rust_lua::{Lua, UserData, Value};
    ///
    /// struct Item;
    /// impl UserData for Item {}
    ///
    /// let mut lua = Lua::new();
    /// let value: Value = lua.create_userdata(Item).to_value();
    /// assert_eq!(value.type_name(), "userdata");
    /// ```
    pub fn to_value(&self) -> Value {
        Value::Userdata(self.clone())
    }

    /// Whether two handles refer to the same userdata in the same state.
    ///
    /// ```
    /// use rust_lua::{Lua, UserData};
    ///
    /// struct Item;
    /// impl UserData for Item {}
    ///
    /// let mut lua = Lua::new();
    /// let a = lua.create_userdata(Item);
    /// let b = lua.create_userdata(Item);
    /// assert!(a.equals(&a.clone()));
    /// assert!(!a.equals(&b));
    /// ```
    pub fn equals(&self, other: &AnyUserData) -> bool {
        self.same(other)
    }

    pub(crate) fn same(&self, other: &AnyUserData) -> bool {
        match (self.inner, other.inner) {
            (RawValue::Userdata(left), RawValue::Userdata(right)) => {
                self.roots.same(&other.roots) && left == right
            }
            _ => false,
        }
    }
}

impl Clone for AnyUserData {
    fn clone(&self) -> AnyUserData {
        AnyUserData {
            inner: self.inner,
            roots: self.roots.clone(),
            root: self.roots.add(self.inner),
        }
    }
}

impl Drop for AnyUserData {
    fn drop(&mut self) {
        self.roots.remove(self.root);
    }
}

impl From<AnyUserData> for Value {
    fn from(userdata: AnyUserData) -> Value {
        Value::Userdata(userdata)
    }
}

/// Allocates a [`UserData`] value in `state`, attaching the per-`TypeId`
/// metatable (creating and caching it on first use) and checking for `__gc`.
pub(super) fn create_userdata<T: UserData + 'static>(
    state: &mut State,
    roots: &RustRoots,
    data: T,
) -> AnyUserData {
    let mt = metatable_for::<T>(state, roots);
    let u = state.new_userdata(Some(Box::new(UserDataPayload(data))), 0);
    let raw = RawValue::Userdata(u);
    let _ = state.heap.set_metatable(raw, Some(mt));
    if let Some(gc_ref) = raw.gc_ref() {
        state.heap.check_finalizer(gc_ref, Some(mt));
    }
    AnyUserData::from_raw(roots, raw)
}

/// Returns the cached metatable for `T`, or builds it once via
/// [`UserData::add_methods`] and stores it in [`State::userdata_metatables`].
fn metatable_for<T: UserData + 'static>(state: &mut State, roots: &RustRoots) -> Gc<HeapTable> {
    let type_id = TypeId::of::<T>();
    if let Some(&mt) = state.userdata_metatables.get(&type_id) {
        return mt;
    }

    let mut registrar = UserDataMethods::<T>::new(roots.clone());
    T::add_methods(&mut registrar);

    let mt = state.heap.alloc(HeapTable::new());
    let name_val = state.new_string(T::type_name().as_bytes());
    let _ = state.raw_set_str(mt, "__name", name_val);

    let mut custom_index: Option<RustClosure> = None;
    for (name, closure) in registrar.meta_methods {
        if name == "__index" {
            custom_index = Some(closure);
        } else {
            let func = alloc_closure(state, closure, RustUpvals::Inline0);
            let _ = state.raw_set_str(mt, &name, RawValue::RustFunction(func));
        }
    }

    if !registrar.methods.is_empty() {
        let methods_table = state.heap.alloc(HeapTable::new());
        for (name, closure) in registrar.methods {
            let func = alloc_closure(state, closure, RustUpvals::Inline0);
            let _ = state.raw_set_str(methods_table, &name, RawValue::RustFunction(func));
        }
        let index_value = match custom_index {
            None => RawValue::Table(methods_table),
            Some(fallback) => {
                let dispatch: RustClosure = Rc::new(move |state: &mut State| {
                    if let RawValue::Table(table) = state.rust_upvalue(0)? {
                        let found = state.heap.table_get(table, state.arg(2))?;
                        if !found.is_nil() {
                            state.push(found)?;
                            return Ok(1);
                        }
                    }
                    fallback(state)
                });
                let upvalues = alloc::vec![RawValue::Table(methods_table)]
                    .into_boxed_slice()
                    .into();
                let func = alloc_closure(state, dispatch, upvalues);
                RawValue::RustFunction(func)
            }
        };
        let _ = state.raw_set_str(mt, "__index", index_value);
    } else if let Some(fallback) = custom_index {
        let func = alloc_closure(state, fallback, RustUpvals::Inline0);
        let _ = state.raw_set_str(mt, "__index", RawValue::RustFunction(func));
    }

    state.userdata_metatables.insert(type_id, mt);
    mt
}

fn alloc_closure(
    state: &mut State,
    closure: RustClosure,
    upvalues: RustUpvals,
) -> Gc<RustFunction> {
    state.heap.alloc(RustFunction {
        func: no_body,
        upvalues,
        closure: Some(closure),
    })
}

/// Checks that argument `arg` is a userdata holding a `UserDataPayload<T>`,
/// otherwise raises Lua's `luaL_typeerror` (`<TypeName> expected, got <actual>`).
fn check_userdata<T: UserData + 'static>(
    state: &mut State,
    arg: usize,
) -> Result<Gc<HeapUserdata>, LuaError> {
    if !state.arg_missing(arg) {
        if let RawValue::Userdata(u) = state.arg(arg) {
            if state.userdata_payload::<UserDataPayload<T>>(u)?.is_some() {
                return Ok(u);
            }
        }
    }
    Err(state.type_error(arg, T::type_name()))
}

fn collect_args(
    state: &mut State,
    roots: &RustRoots,
    first: usize,
) -> Result<Vec<Value>, LuaError> {
    let count = state.arg_count();
    let mut args = Vec::with_capacity(count.saturating_sub(first - 1));
    for index in first..=count {
        let arg = match value::from_raw(state, roots, state.arg(index)) {
            Ok(arg) => arg,
            Err(error) => return Err(error.into_lua_error(state)),
        };
        args.push(arg);
    }
    Ok(args)
}

fn push_results<R: IntoLuaMulti>(
    state: &mut State,
    roots: &RustRoots,
    results: R,
) -> Result<usize, LuaError> {
    let results = results
        .into_lua_multi()
        .map_err(|error| error.into_lua_error(state))?;
    let count = results.len();
    for result in results {
        let raw = match value::into_raw(state, roots, result) {
            Ok(raw) => raw,
            Err(error) => return Err(error.into_lua_error(state)),
        };
        state.push(raw)?;
    }
    Ok(count)
}

fn make_method<T, A, R, F>(roots: RustRoots, callback: F) -> RustClosure
where
    T: UserData + 'static,
    A: FromLuaMulti,
    R: IntoLuaMulti,
    F: Fn(&T, A) -> Result<R, Error> + 'static,
{
    Rc::new(move |state: &mut State| {
        let u = check_userdata::<T>(state, 1)?;
        let args = collect_args(state, &roots, 2)?;
        let args = A::from_lua_multi(args).map_err(|error| error.into_lua_error(state))?;
        let results = match state.userdata_payload::<UserDataPayload<T>>(u)? {
            Some(payload) => callback(&payload.0, args),
            None => return Err(state.type_error(1, T::type_name())),
        }
        .map_err(|error| error.into_lua_error(state))?;
        push_results(state, &roots, results)
    })
}

fn make_method_mut<T, A, R, F>(roots: RustRoots, callback: F) -> RustClosure
where
    T: UserData + 'static,
    A: FromLuaMulti,
    R: IntoLuaMulti,
    F: Fn(&mut T, A) -> Result<R, Error> + 'static,
{
    Rc::new(move |state: &mut State| {
        let u = check_userdata::<T>(state, 1)?;
        let args = collect_args(state, &roots, 2)?;
        let args = A::from_lua_multi(args).map_err(|error| error.into_lua_error(state))?;
        let results = state
            .userdata_payload_mut(u, |payload: &mut UserDataPayload<T>| {
                callback(&mut payload.0, args)
            })?
            .ok_or_else(|| state.type_error(1, T::type_name()))?
            .map_err(|error| error.into_lua_error(state))?;
        push_results(state, &roots, results)
    })
}

fn make_function<A, R, F>(roots: RustRoots, callback: F) -> RustClosure
where
    A: FromLuaMulti,
    R: IntoLuaMulti,
    F: Fn(A) -> Result<R, Error> + 'static,
{
    Rc::new(move |state: &mut State| {
        let args = collect_args(state, &roots, 1)?;
        let args = A::from_lua_multi(args).map_err(|error| error.into_lua_error(state))?;
        let results = callback(args).map_err(|error| error.into_lua_error(state))?;
        push_results(state, &roots, results)
    })
}

/// The short name of a Rust type from [`core::any::type_name`]: everything
/// after the last `::` before any generic argument list `<...>`.
fn short_type_name(full: &'static str) -> &'static str {
    let prefix = match full.find('<') {
        Some(pos) => &full[..pos],
        None => full,
    };
    match prefix.rfind("::") {
        Some(pos) => &full[pos + 2..],
        None => full,
    }
}

fn stale_userdata() -> Error {
    Error::conversion("the userdata handle is stale")
}

fn wrong_userdata_type<T: 'static>() -> Error {
    Error::conversion(alloc::format!(
        "userdata is not of type {}",
        short_type_name(core::any::type_name::<T>())
    ))
}

#[cfg(all(test, feature = "compiler", feature = "libs"))]
mod tests {
    use alloc::format;
    use alloc::rc::Rc;
    use alloc::string::{String, ToString};
    use alloc::vec::Vec;
    use core::cell::{Cell, RefCell};

    use super::*;
    use crate::{ErrorKind, Lua};

    struct Foo {
        value: i64,
    }

    impl UserData for Foo {
        fn add_methods(methods: &mut UserDataMethods<Self>) {
            methods.add_method("x", |this, ()| Ok(this.value));
            methods.add_method_mut("add", |this, delta: i64| {
                this.value += delta;
                Ok(this.value)
            });
            methods.add_function("make_sum", |(a, b): (i64, i64)| Ok(a + b));
            methods.add_meta_method("__tostring", |this, ()| Ok(format!("Foo({})", this.value)));
            methods.add_meta_method("__len", |this, ()| Ok(this.value));
            methods.add_meta_method("__unm", |this, ()| Ok(-this.value));
            methods.add_meta_method("__add", |this, rhs: i64| Ok(this.value + rhs));
            methods.add_meta_method("__eq", |this, other: AnyUserData| {
                let _ = (this, other);
                Ok(true)
            });
            methods.add_meta_method_mut("__call", |this, n: i64| {
                this.value = n;
                Ok(this.value)
            });
        }
    }

    struct Bar;

    impl UserData for Bar {
        fn add_methods(methods: &mut UserDataMethods<Self>) {
            methods.add_method("ping", |_, ()| Ok(String::from("pong")));
        }
    }

    struct CustomNamed;

    impl UserData for CustomNamed {
        fn type_name() -> &'static str {
            "CustomThing"
        }
    }

    struct WithIndexAndMethods {
        x: i64,
        y: i64,
    }

    impl UserData for WithIndexAndMethods {
        fn add_methods(methods: &mut UserDataMethods<Self>) {
            methods.add_method("sum", |this, ()| Ok(this.x + this.y));
            methods.add_meta_method("__index", |this, key: String| match key.as_str() {
                "x" => Ok(Some(this.x)),
                "y" => Ok(Some(this.y)),
                _ => Ok(None),
            });
            methods.add_meta_method_mut("__newindex", |this, (key, val): (String, i64)| {
                match key.as_str() {
                    "x" => this.x = val,
                    "y" => this.y = val,
                    _ => return Err(Error::runtime(format!("unknown field '{key}'"))),
                }
                Ok(())
            });
        }
    }

    struct IndexOnly(i64);

    impl UserData for IndexOnly {
        fn add_methods(methods: &mut UserDataMethods<Self>) {
            methods.add_meta_method("__index", |this, key: String| {
                if key == "val" {
                    Ok(Some(this.0))
                } else {
                    Ok(None)
                }
            });
        }
    }

    struct Commutative;

    impl UserData for Commutative {
        fn add_methods(methods: &mut UserDataMethods<Self>) {
            methods.add_meta_function("__add", |(a, b): (Value, Value)| {
                Ok(format!("{}+{}", a.type_name(), b.type_name()))
            });
        }
    }

    struct Tracked {
        drops: Rc<Cell<usize>>,
        log: Rc<RefCell<Vec<&'static str>>>,
    }

    impl Drop for Tracked {
        fn drop(&mut self) {
            self.drops.set(self.drops.get() + 1);
            self.log.borrow_mut().push("drop");
        }
    }

    impl UserData for Tracked {
        fn add_methods(methods: &mut UserDataMethods<Self>) {
            methods.add_meta_method("__gc", |this, ()| {
                this.log.borrow_mut().push("gc");
                Ok(())
            });
        }
    }

    struct SimpleTracked(Rc<Cell<usize>>);

    impl Drop for SimpleTracked {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    impl UserData for SimpleTracked {}

    #[test]
    fn short_type_name_handles_plain_pathed_and_generic_names() {
        assert_eq!(short_type_name("Foo"), "Foo");
        assert_eq!(short_type_name("a::b::Foo"), "Foo");
        assert_eq!(
            short_type_name("a::b::Wrap<c::d::Inner>"),
            "Wrap<c::d::Inner>"
        );
        assert_eq!(short_type_name("Wrap<c::d::Inner>"), "Wrap<c::d::Inner>");
    }

    #[test]
    fn methods_functions_and_metamethods_work_from_lua() {
        let mut lua = Lua::new();
        let foo = lua.create_userdata(Foo { value: 10 });
        let foo2 = lua.create_userdata(Foo { value: 20 });
        lua.set_global("foo", foo.clone()).unwrap();
        lua.set_global("foo2", foo2).unwrap();

        assert_eq!(lua.eval::<i64>("return foo:x()").unwrap(), 10);
        assert_eq!(lua.eval::<i64>("return foo:add(5)").unwrap(), 15);
        assert_eq!(lua.eval::<i64>("return foo.make_sum(3, 4)").unwrap(), 7);
        assert_eq!(
            lua.eval::<String>("return tostring(foo)").unwrap(),
            "Foo(15)"
        );
        assert_eq!(lua.eval::<i64>("return #foo").unwrap(), 15);
        assert_eq!(lua.eval::<i64>("return -foo").unwrap(), -15);
        assert_eq!(lua.eval::<i64>("return foo + 5").unwrap(), 20);
        assert!(lua.eval::<bool>("return foo == foo2").unwrap());
        assert_eq!(lua.eval::<i64>("return foo(99)").unwrap(), 99);
        assert_eq!(foo.borrow::<Foo, _>(&lua, |f| f.value).unwrap(), 99);
    }

    #[test]
    fn one_metatable_per_rust_type_and_custom_type_name() {
        let mut lua = Lua::new();
        let a = lua.create_userdata(Foo { value: 1 });
        let b = lua.create_userdata(Foo { value: 2 });
        let bar = lua.create_userdata(Bar);
        let custom = lua.create_userdata(CustomNamed);
        lua.set_global("a", a.clone()).unwrap();
        lua.set_global("b", b.clone()).unwrap();
        lua.set_global("bar", bar.clone()).unwrap();
        lua.set_global("custom", custom.clone()).unwrap();

        assert!(
            lua.eval::<bool>("return getmetatable(a) == getmetatable(b)")
                .unwrap()
        );
        assert!(
            lua.eval::<bool>("return getmetatable(a) ~= getmetatable(bar)")
                .unwrap()
        );
        assert_eq!(
            lua.eval::<String>("return getmetatable(a).__name").unwrap(),
            "Foo"
        );
        assert_eq!(
            lua.eval::<String>("return getmetatable(custom).__name")
                .unwrap(),
            "CustomThing"
        );
        let custom_str: String = lua.eval("return tostring(custom)").unwrap();
        assert!(custom_str.starts_with("CustomThing: 0x"), "{custom_str}");

        let mt_a = a.metatable(&lua).unwrap().unwrap();
        let mt_b = b.metatable(&lua).unwrap().unwrap();
        assert!(mt_a.equals(&mt_b));
    }

    #[test]
    fn wrong_type_gives_lua_arg_error() {
        let mut lua = Lua::new();
        let foo = lua.create_userdata(Foo { value: 1 });
        let bar = lua.create_userdata(Bar);
        lua.set_global("foo", foo).unwrap();
        lua.set_global("bar", bar).unwrap();

        let err = lua.eval::<i64>("return foo.x(123)").unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Runtime);
        assert_eq!(
            err.message(),
            "string:1: bad argument #1 to 'x' (Foo expected, got number)"
        );

        let err = lua.eval::<i64>("return foo.x(bar)").unwrap_err();
        assert_eq!(
            err.message(),
            "string:1: bad argument #1 to 'x' (Foo expected, got Bar)"
        );

        let err = lua.eval::<i64>("return foo.x()").unwrap_err();
        assert_eq!(
            err.message(),
            "string:1: bad argument #1 to 'x' (Foo expected, got no value)"
        );

        let err = lua
            .eval::<i64>("local fake = setmetatable({}, getmetatable(foo)); return foo.x(fake)")
            .unwrap_err();
        assert_eq!(
            err.message(),
            "string:1: bad argument #1 to 'x' (Foo expected, got Foo)"
        );

        let err = lua.eval::<i64>("return foo.add(123, 1)").unwrap_err();
        assert_eq!(
            err.message(),
            "string:1: bad argument #1 to 'add' (Foo expected, got number)"
        );

        // Method call syntax on wrong self produces Lua's `calling '...' on bad self`.
        let err = lua
            .eval::<i64>("local fake = setmetatable({}, {__index = getmetatable(foo).__index}); return fake:x()")
            .unwrap_err();
        assert_eq!(
            err.message(),
            "string:1: calling 'x' on bad self (Foo expected, got table)"
        );
    }

    #[test]
    fn custom_index_works_both_alone_and_with_methods() {
        let mut lua = Lua::new();
        let pt = lua.create_userdata(WithIndexAndMethods { x: 3, y: 4 });
        lua.set_global("pt", pt).unwrap();

        assert_eq!(lua.eval::<i64>("return pt:sum()").unwrap(), 7);
        assert_eq!(lua.eval::<i64>("return pt.x").unwrap(), 3);
        assert_eq!(lua.eval::<i64>("return pt.y").unwrap(), 4);
        assert_eq!(lua.eval::<Value>("return pt.z").unwrap(), Value::Nil);
        lua.exec("pt.x = 10; pt.y = 20").unwrap();
        assert_eq!(lua.eval::<i64>("return pt:sum()").unwrap(), 30);
        let err = lua.exec("pt.z = 1").unwrap_err();
        assert!(err.message().ends_with("unknown field 'z'"), "{}", err);

        let io = lua.create_userdata(IndexOnly(55));
        lua.set_global("io_ud", io).unwrap();
        assert_eq!(lua.eval::<i64>("return io_ud.val").unwrap(), 55);
        assert_eq!(
            lua.eval::<Value>("return io_ud.missing").unwrap(),
            Value::Nil
        );

        let c = lua.create_userdata(Commutative);
        lua.set_global("c", c).unwrap();
        assert_eq!(
            lua.eval::<String>("return 1 + c").unwrap(),
            "number+userdata"
        );
    }

    #[test]
    fn borrow_borrow_mut_is_equals_and_value_conversions() {
        let mut lua = Lua::new();
        let foo = lua.create_userdata(Foo { value: 7 });
        let bar = lua.create_userdata(Bar);

        assert!(foo.is::<Foo>(&lua).unwrap());
        assert!(!foo.is::<Bar>(&lua).unwrap());
        assert_eq!(foo.borrow::<Foo, _>(&lua, |f| f.value).unwrap(), 7);
        foo.borrow_mut::<Foo, _>(&mut lua, |f| f.value = 42)
            .unwrap();
        assert_eq!(foo.borrow::<Foo, _>(&lua, |f| f.value).unwrap(), 42);

        let err = foo.borrow::<Bar, _>(&lua, |_| ()).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Conversion);
        assert_eq!(err.message(), "userdata is not of type Bar");

        let err = foo.borrow_mut::<Bar, _>(&mut lua, |_| ()).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Conversion);
        assert_eq!(err.message(), "userdata is not of type Bar");

        assert!(foo.equals(&foo.clone()));
        assert!(!foo.equals(&bar));

        let val: Value = foo.clone().into();
        assert_eq!(val.type_name(), "userdata");
        assert_eq!(val.to_string(), "userdata");
        assert!(val.as_userdata().unwrap().equals(&foo));
        assert!(Value::Nil.as_userdata().is_none());
        assert_eq!(val, foo.to_value());
        assert_ne!(val, bar.to_value());
    }

    #[test]
    fn drops_on_gc_and_on_lua_close_and_drop() {
        // Without __gc: dropped on garbage collection.
        let drops = Rc::new(Cell::new(0));
        let mut lua = Lua::new();
        {
            let ud = lua.create_userdata(SimpleTracked(Rc::clone(&drops)));
            lua.set_global("u", ud).unwrap();
        }
        lua.collect_garbage();
        assert_eq!(drops.get(), 0);
        lua.exec("u = nil").unwrap();
        lua.collect_garbage();
        assert_eq!(drops.get(), 1);

        // With __gc: finalizer runs before Rust drop on collection.
        let drops2 = Rc::new(Cell::new(0));
        let log = Rc::new(RefCell::new(Vec::new()));
        {
            let ud = lua.create_userdata(Tracked {
                drops: Rc::clone(&drops2),
                log: Rc::clone(&log),
            });
            lua.set_global("t", ud).unwrap();
        }
        lua.exec("t = nil").unwrap();
        lua.collect_garbage();
        // First collection calls __gc; second sweeps the finalized userdata.
        lua.collect_garbage();
        assert_eq!(drops2.get(), 1);
        assert_eq!(log.borrow().as_slice(), &["gc", "drop"]);

        // Still reachable userdata is dropped on Lua::close().
        let close_drops = Rc::new(Cell::new(0));
        let close_log = Rc::new(RefCell::new(Vec::new()));
        let mut lua2 = Lua::new();
        let ud_kept = lua2.create_userdata(Tracked {
            drops: Rc::clone(&close_drops),
            log: Rc::clone(&close_log),
        });
        lua2.set_global("kept", ud_kept.clone()).unwrap();
        lua2.close();
        assert_eq!(close_drops.get(), 1);
        assert_eq!(close_log.borrow().as_slice(), &["gc", "drop"]);
        drop(ud_kept);

        // Still reachable userdata is dropped when Lua is dropped.
        let drop_count = Rc::new(Cell::new(0));
        {
            let mut lua3 = Lua::new();
            let ud = lua3.create_userdata(SimpleTracked(Rc::clone(&drop_count)));
            lua3.set_global("u", ud).unwrap();
        }
        assert_eq!(drop_count.get(), 1);
    }

    #[test]
    fn survives_gc_stress_and_step_stress() {
        for step_stress in [false, true] {
            let mut lua = Lua::new();
            lua.state.gc_stress = !step_stress;
            lua.state.gc_step_stress = step_stress;

            let foo = lua.create_userdata(Foo { value: 1 });
            lua.set_global("foo", foo.clone()).unwrap();
            let pt = lua.create_userdata(WithIndexAndMethods { x: 2, y: 3 });
            lua.set_global("pt", pt.clone()).unwrap();

            let total: i64 = lua
                .eval(
                    r#"
                    local sum = 0
                    for i = 1, 50 do
                        local tmp = { i, tostring(foo), pt.x }
                        sum = sum + foo:add(1) + pt:sum() + #tmp
                    end
                    return sum
                    "#,
                )
                .unwrap();
            assert!(total > 0);
            assert_eq!(foo.borrow::<Foo, _>(&lua, |f| f.value).unwrap(), 51);
        }
    }

    #[test]
    fn cross_state_and_stale_handles_are_rejected() {
        let mut lua1 = Lua::new();
        let mut lua2 = Lua::new();
        let foreign = lua2.create_userdata(Foo { value: 1 });

        assert!(!foreign.equals(&lua1.create_userdata(Foo { value: 1 })));
        for err in [
            foreign.is::<Foo>(&lua1).unwrap_err(),
            foreign.borrow::<Foo, _>(&lua1, |f| f.value).unwrap_err(),
            foreign
                .borrow_mut::<Foo, _>(&mut lua1, |f| f.value)
                .unwrap_err(),
            foreign.metatable(&lua1).unwrap_err(),
            lua1.set_global("x", foreign.clone()).unwrap_err(),
        ] {
            assert_eq!(err.kind(), ErrorKind::Conversion);
            assert!(err.message().contains("different Lua state"), "{}", err);
        }

        // Stale handle detection.
        let ud = lua1.create_userdata(Foo { value: 5 });
        let inner = ud.inner;
        drop(ud);
        lua1.collect_garbage();
        let stale = AnyUserData::from_raw(&lua1.roots, inner);
        for err in [
            stale.is::<Foo>(&lua1).unwrap_err(),
            stale.borrow::<Foo, _>(&lua1, |f| f.value).unwrap_err(),
            stale
                .borrow_mut::<Foo, _>(&mut lua1, |f| f.value)
                .unwrap_err(),
            stale.metatable(&lua1).unwrap_err(),
        ] {
            assert_eq!(err.kind(), ErrorKind::Conversion);
            assert_eq!(err.message(), "the userdata handle is stale");
        }
    }

    #[test]
    fn callback_errors_and_conversion_errors_propagate_to_lua() {
        struct Bad;
        impl UserData for Bad {
            fn add_methods(methods: &mut UserDataMethods<Self>) {
                methods.add_method("need_int", |_, n: i64| Ok(n));
                methods.add_method("fail", |_, ()| Err::<(), _>(Error::runtime("boom")));
                methods.add_method("bad_ret", |_, ()| Ok(u64::MAX));
                methods.add_function("fn_err", |n: i64| Ok(n));
            }
        }

        let mut lua = Lua::new();
        let other_lua_ud = Lua::new().create_userdata(Bar);
        struct ForeignReturn(AnyUserData);
        impl UserData for ForeignReturn {
            fn add_methods(methods: &mut UserDataMethods<Self>) {
                methods.add_method("give", |this, ()| Ok(this.0.clone()));
            }
        }
        let bad = lua.create_userdata(Bad);
        let fr = lua.create_userdata(ForeignReturn(other_lua_ud));
        lua.set_global("bad", bad).unwrap();
        lua.set_global("fr", fr).unwrap();

        let err = lua.exec("bad:need_int('nope')").unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Runtime);
        assert!(err.message().contains("expected an integer"), "{}", err);

        let err = lua.exec("bad:fail()").unwrap_err();
        assert!(err.message().ends_with("boom"), "{}", err);

        let err = lua.exec("bad:bad_ret()").unwrap_err();
        assert!(err.message().contains("out of range"), "{}", err);

        let err = lua.exec("bad.fn_err('nope')").unwrap_err();
        assert!(err.message().contains("expected an integer"), "{}", err);

        let err = lua.exec("fr:give()").unwrap_err();
        assert!(err.message().contains("different Lua state"), "{}", err);

        // Passing the wrong value type (a thread) to a userdata method fails cleanly.
        let err = lua
            .exec("bad:need_int(coroutine.create(function() end))")
            .unwrap_err();
        assert!(
            err.message().contains("expected an integer, got thread"),
            "{}",
            err
        );
    }

    #[test]
    fn debug_formats_userdata_methods() {
        let lua = Lua::new();
        let mut registrar = UserDataMethods::<Foo>::new(lua.roots.clone());
        Foo::add_methods(&mut registrar);
        let dbg = format!("{registrar:?}");
        assert!(dbg.contains("UserDataMethods"), "{dbg}");
        assert!(dbg.contains("\"x\""), "{dbg}");
        assert!(dbg.contains("\"__tostring\""), "{dbg}");
    }
}
