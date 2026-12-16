//! The public embedding API.

mod builder;
mod convert;
mod error;
mod userdata;
mod value;

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use crate::atomics::{Arc, AtomicBool};
#[cfg(not(feature = "compiler"))]
use crate::compile::NO_COMPILER_MSG;
use crate::compile::Proto;
#[cfg(feature = "compiler")]
use crate::compile::compile_chunk as compile_proto_chunk;
use crate::compile::undump::undump_with_limit;
use crate::compile::{is_binary, prepare_file_source};
use crate::heap::HeapConfig;
use crate::table::Table as HeapTable;
use crate::value::{RustClosure, RustFunction, Value as RawValue};
use crate::vm::{RustRoots, State};

#[cfg(feature = "opcode-stats")]
pub use crate::vm::OpcodeStats;
pub use builder::LuaBuilder;
pub use convert::{FromLua, FromLuaMulti, IntoLua, IntoLuaMulti};
pub use error::{Error, ErrorKind};
pub use userdata::{AnyUserData, UserData, UserDataMethods};
pub use value::{Function, Table, Thread, Value};

/// A standard library that a [`Lua`] state can open.
///
/// [`Lua::new`] opens every library that is compiled in. A bare state from
/// [`Lua::empty`] opens only the libraries passed to [`Lua::open_libs`].
///
/// The base library is always compiled in. Each other `no_std` library is
/// controlled by its Cargo feature (`lib-package`, `lib-coroutine`,
/// `lib-string`, `lib-table`, `lib-math`, `lib-utf8`, `lib-debug`, or the
/// aggregate `libs`), and `io` and `os` require `std`. Passing a variant
/// whose feature is not enabled to [`Lua::open_libs`] is a no-op.
///
/// ```
/// use rust_lua::{Lua, StdLib};
///
/// let mut lua = Lua::empty();
/// lua.open_libs([StdLib::Base, StdLib::Coroutine, StdLib::Os]);
/// # #[cfg(feature = "std")]
/// assert_eq!(lua.load("return os.time{year=2000, month=1, day=1} ~= nil").eval::<bool>().unwrap(), true);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum StdLib {
    /// The base library: `print`, `pcall`, `error`, … (#10). Always compiled in.
    Base,
    /// The package library: `require`, `package`, … (`lib-package` feature).
    Package,
    /// The `coroutine` library (`lib-coroutine` feature).
    Coroutine,
    /// The `string` library (`lib-string` feature).
    String,
    /// The `table` library (`lib-table` feature).
    Table,
    /// The `math` library (`lib-math` feature).
    Math,
    /// The `io` library, with the `std` feature; without it, a no-op.
    Io,
    /// The `os` library, with the `std` feature; without it, a no-op.
    Os,
    /// The `utf8` library (`lib-utf8` feature).
    Utf8,
    /// The `debug` library (`lib-debug` feature).
    Debug,
}

impl StdLib {
    /// Every standard library, in the order the reference opens them.
    ///
    /// ```
    /// use rust_lua::StdLib;
    ///
    /// assert_eq!(StdLib::ALL.len(), 10);
    /// assert_eq!(StdLib::ALL[0], StdLib::Base);
    /// ```
    pub const ALL: [StdLib; 10] = [
        StdLib::Base,
        StdLib::Package,
        StdLib::Coroutine,
        StdLib::String,
        StdLib::Table,
        StdLib::Math,
        StdLib::Io,
        StdLib::Os,
        StdLib::Utf8,
        StdLib::Debug,
    ];
}

/// Interrupts the Lua code running in a [`Lua`] state, from another thread
/// or a signal handler (the Ctrl-C of `lua.c`, whose hook `lstop` raises
/// `interrupted!`). Get one with [`Lua::interrupt_handle`].
///
/// [`interrupt`](Self::interrupt) only sets an atomic flag, so it is safe
/// to call from a signal handler, and it works without the `std` feature.
/// The running Lua code checks the flag with its debug hooks: when a Lua
/// function starts or continues after a call, after a jump (so loops stop),
/// and after an instruction that called other code. There the code fails
/// with the error `interrupted!`, with the position of the function that
/// called the interrupted one if that is a Lua function, as `luaL_error`
/// gives it; a protected call (`pcall`) can catch it. The request is then
/// consumed. While a hook set by `debug.sethook` runs, the interrupt waits
/// until the hook returns. Rust functions are not interrupted, but the Lua
/// code they call is.
///
/// A request made while no Lua code runs stays pending until Lua code runs
/// or [`clear`](Self::clear) withdraws it.
///
/// ```
/// use rust_lua::Lua;
///
/// let mut lua = Lua::new();
/// let handle = lua.interrupt_handle();
/// // Stands in for another thread that interrupts while the loop runs.
/// let stop = lua.create_function(move |()| {
///     handle.interrupt();
///     Ok(())
/// });
/// lua.set_global("stop", stop).unwrap();
/// let caught: String = lua
///     .eval("local ok, e = pcall(function() stop() while true do end end) return e")
///     .unwrap();
/// assert_eq!(caught, "interrupted!");
/// // The request is consumed: the state runs code again.
/// assert_eq!(lua.eval::<i64>("return 1 + 1").unwrap(), 2);
/// ```
#[derive(Debug, Clone)]
pub struct InterruptHandle {
    flag: Arc<AtomicBool>,
}

impl InterruptHandle {
    /// Asks the running Lua code to stop with the error `interrupted!`.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// let handle = lua.interrupt_handle();
    /// handle.interrupt();
    /// assert!(handle.is_pending());
    /// assert!(lua.exec("for i = 1, 10 do end").is_err());
    /// assert!(!handle.is_pending());
    /// ```
    pub fn interrupt(&self) {
        self.flag.store(true, Ordering::Relaxed);
    }

    /// Whether an interrupt is requested and not consumed yet.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let lua = Lua::new();
    /// assert!(!lua.interrupt_handle().is_pending());
    /// ```
    pub fn is_pending(&self) -> bool {
        self.flag.load(Ordering::Relaxed)
    }

    /// Withdraws a pending interrupt request.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// let handle = lua.interrupt_handle();
    /// handle.interrupt();
    /// handle.clear();
    /// assert!(lua.exec("for i = 1, 10 do end").is_ok());
    /// ```
    pub fn clear(&self) {
        self.flag.store(false, Ordering::Relaxed);
    }
}

/// A Lua interpreter: a state with its globals, heap and standard
/// libraries.
///
/// ```
/// use rust_lua::Lua;
///
/// let mut lua = Lua::new();
/// let answer: i64 = lua.load("return 6 * 7").eval().unwrap();
/// assert_eq!(answer, 42);
/// ```
#[derive(Debug)]
pub struct Lua {
    pub(crate) state: State,
    pub(crate) roots: RustRoots,
}

impl Default for Lua {
    fn default() -> Self {
        Lua::new()
    }
}

impl Lua {
    /// A new state with every standard library that is implemented (see
    /// [`StdLib`]).
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// assert_eq!(lua.load("return print ~= nil").eval::<bool>().unwrap(), true);
    /// ```
    pub fn new() -> Lua {
        Lua::builder().build()
    }

    /// Starts configuring a new [`Lua`] state (see [`LuaBuilder`]).
    ///
    /// Without further options, [`LuaBuilder::build`] behaves like
    /// [`Lua::new`].
    ///
    /// ```
    /// use rust_lua::{Lua, StdLib};
    ///
    /// let mut lua = Lua::builder().libs([StdLib::Base, StdLib::Math]).build();
    /// assert_eq!(lua.eval::<i64>("return math.abs(-42)").unwrap(), 42);
    /// assert!(lua.eval::<bool>("return table == nil").unwrap());
    /// ```
    pub fn builder() -> LuaBuilder {
        LuaBuilder::default()
    }

    /// A new state without any standard library, whose globals table is
    /// empty. Add libraries with [`open_libs`](Self::open_libs).
    ///
    /// ```
    /// use rust_lua::{Lua, StdLib, Value};
    ///
    /// let mut lua = Lua::empty();
    /// assert_eq!(lua.load("return print").eval::<Value>().unwrap(), Value::Nil);
    /// lua.open_libs([StdLib::Base]);
    /// ```
    pub fn empty() -> Lua {
        let roots = RustRoots::default();
        let mut state = State::bare(HeapConfig::default());
        state.rust_roots = roots.clone();
        Lua { state, roots }
    }

    /// Opens the given standard libraries, registering their functions in
    /// the globals table. Opening a library twice is harmless.
    ///
    /// ```
    /// use rust_lua::{Lua, StdLib};
    ///
    /// let mut lua = Lua::empty();
    /// lua.open_libs([StdLib::Base, StdLib::Package, StdLib::Coroutine]);
    /// assert_eq!(lua.load("return coroutine ~= nil").eval::<bool>().unwrap(), true);
    /// assert_eq!(lua.load("return type(require)").eval::<String>().unwrap(), "function");
    /// ```
    pub fn open_libs(&mut self, libs: impl IntoIterator<Item = StdLib>) -> &mut Self {
        for lib in libs {
            match lib {
                StdLib::Base => self.state.open_base(),
                #[cfg(feature = "lib-package")]
                StdLib::Package => self.state.open_package(),
                #[cfg(feature = "lib-coroutine")]
                StdLib::Coroutine => self.state.open_coroutine(),
                #[cfg(feature = "lib-string")]
                StdLib::String => self.state.open_string(),
                #[cfg(feature = "lib-table")]
                StdLib::Table => self.state.open_table(),
                #[cfg(feature = "lib-math")]
                StdLib::Math => self.state.open_math(),
                #[cfg(feature = "lib-utf8")]
                StdLib::Utf8 => self.state.open_utf8(),
                #[cfg(feature = "lib-debug")]
                StdLib::Debug => self.state.open_debug(),
                #[cfg(feature = "std")]
                StdLib::Io => self.state.open_io(),
                #[cfg(feature = "std")]
                StdLib::Os => self.state.open_os(),
                #[allow(unreachable_patterns)]
                _ => {}
            }
        }
        self
    }

    /// The globals table.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// let globals = lua.globals();
    /// assert!(globals.equals(&lua.globals()));
    /// ```
    pub fn globals(&mut self) -> Table {
        Table::from_raw(&self.roots, RawValue::Table(self.state.globals))
    }

    /// The global `name`, converted to `T`.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// lua.exec("x = 7").unwrap();
    /// assert_eq!(lua.get_global::<i64>("name").unwrap_or(-1), -1);
    /// assert_eq!(lua.get_global::<i64>("x").unwrap(), 7);
    /// ```
    pub fn get_global<T: FromLua>(&mut self, name: &str) -> Result<T, Error> {
        let globals = self.globals();
        globals.get(self, name)
    }

    /// Sets the global `name` to `value` (a raw set, without metamethods).
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// lua.set_global("answer", 42).unwrap();
    /// assert_eq!(lua.load("return answer").eval::<i64>().unwrap(), 42);
    /// ```
    pub fn set_global(&mut self, name: &str, value: impl IntoLua) -> Result<(), Error> {
        let globals = self.globals();
        globals.set(self, name, value)
    }

    /// A new, empty table.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// let table = lua.create_table();
    /// assert_eq!(table.length(&lua).unwrap(), 0);
    /// ```
    pub fn create_table(&mut self) -> Table {
        let table = self.state.heap.alloc(HeapTable::new());
        Table::from_raw(&self.roots, RawValue::Table(table))
    }

    /// Creates a Lua userdata holding the Rust value `data`.
    ///
    /// One metatable is built per Rust type `T` via [`UserData::add_methods`]
    /// on first use in this state and shared by every instance of `T`. `data`
    /// is dropped when the userdata is collected or when the state is closed
    /// or dropped.
    ///
    /// ```
    /// use rust_lua::{Lua, UserData, UserDataMethods};
    ///
    /// struct Counter(i64);
    /// impl UserData for Counter {
    ///     fn add_methods(methods: &mut UserDataMethods<Self>) {
    ///         methods.add_method_mut("inc", |this, ()| {
    ///             this.0 += 1;
    ///             Ok(this.0)
    ///         });
    ///     }
    /// }
    ///
    /// let mut lua = Lua::new();
    /// let counter = lua.create_userdata(Counter(0));
    /// lua.set_global("c", counter).unwrap();
    /// assert_eq!(lua.eval::<i64>("return c:inc()").unwrap(), 1);
    /// ```
    pub fn create_userdata<T: UserData + 'static>(&mut self, data: T) -> AnyUserData {
        userdata::create_userdata(&mut self.state, &self.roots, data)
    }

    /// Registers a Rust closure as a Lua function.
    ///
    /// `callback` receives the arguments converted to `A` and returns the
    /// results as `R` (a single value or a tuple). Inside the closure,
    /// [`FromLua`](crate::FromLua) and
    /// [`IntoLua`](crate::IntoLua) work on the argument and result values;
    /// the closure can also capture Rust state.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// let add = lua.create_function(|(a, b): (i64, i64)| Ok(a + b));
    /// lua.set_global("add", add).unwrap();
    /// assert_eq!(lua.load("return add(2, 3)").eval::<i64>().unwrap(), 5);
    /// ```
    pub fn create_function<A, R, F>(&mut self, callback: F) -> Function
    where
        A: FromLuaMulti,
        R: IntoLuaMulti,
        F: Fn(A) -> Result<R, Error> + 'static,
    {
        let roots = self.roots.clone();
        let closure: RustClosure = Rc::new(move |state: &mut State| {
            let count = state.arg_count();
            let mut args = Vec::with_capacity(count);
            for index in 1..=count {
                let arg = match value::from_raw(state, &roots, state.arg(index)) {
                    Ok(arg) => arg,
                    Err(error) => return Err(error.into_lua_error(state)),
                };
                args.push(arg);
            }
            let args = A::from_lua_multi(args).map_err(|error| error.into_lua_error(state))?;
            let results = callback(args).map_err(|error| error.into_lua_error(state))?;
            let results = results
                .into_lua_multi()
                .map_err(|error| error.into_lua_error(state))?;
            let count = results.len();
            for result in results {
                let raw = match value::into_raw(state, &roots, result) {
                    Ok(raw) => raw,
                    Err(error) => return Err(error.into_lua_error(state)),
                };
                state.push(raw)?;
            }
            Ok(count)
        });
        let function = self.state.heap.alloc(RustFunction {
            func: no_body,
            upvalues: crate::value::RustUpvals::Inline0,
            closure: Some(closure),
        });
        Function::from_raw(&self.roots, RawValue::RustFunction(function))
    }

    /// The `tostring` text of `value`, without metamethods: primitive
    /// values print as Lua's `tostring` prints them, and tables and
    /// functions get their type and handle. (`__tostring` and `__name`
    /// arrive with the full base library, #10.)
    ///
    /// ```
    /// use rust_lua::{Lua, Value};
    ///
    /// let mut lua = Lua::new();
    /// let value = lua.load("return 1.5").eval::<Value>().unwrap();
    /// assert_eq!(lua.to_string(&value).unwrap(), "1.5");
    /// ```
    pub fn to_string(&mut self, value: &Value) -> Result<String, Error> {
        let raw = value::into_raw(&mut self.state, &self.roots, value.clone())?;
        let mut text = Vec::new();
        self.state
            .push_tostring(&mut text, raw)
            .map_err(|error| Error::from_lua(&mut self.state, error))?;
        Ok(String::from_utf8_lossy(&text).into_owned())
    }

    /// Turns warnings on or off (`lua_warning(L, "@on", 0)` and
    /// `lua_warning(L, "@off", 0)`): while they are off, `warn` and the
    /// interpreter's own warnings write nothing. A new state starts with
    /// warnings on, as `luaL_newstate` does; the standalone interpreter
    /// turns them off and `-W` turns them back on.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// lua.set_warnings(true);
    /// lua.exec("warn('this goes to standard error')").unwrap();
    /// lua.set_warnings(false);
    /// lua.exec("warn('this one is not printed')").unwrap();
    /// ```
    pub fn set_warnings(&mut self, enabled: bool) {
        self.state
            .warn(if enabled { b"@on" } else { b"@off" }, false);
    }

    /// Emits a warning, or a piece of one (`lua_warning`): with
    /// `to_continue` the next call continues the same warning, so
    /// `warning("a", true)` then `warning("b", false)` writes one line,
    /// `Lua warning: ab`. Like `warn`, it writes nothing while warnings are
    /// off, and a message starting with `@` at the start of a warning is a
    /// control message (`@on`, `@off`).
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// lua.warning("unable to load readline library '", true);
    /// lua.warning("xuxu", true);
    /// lua.warning("'", false);
    /// ```
    pub fn warning(&mut self, message: impl AsRef<[u8]>, to_continue: bool) {
        self.state.warn(message.as_ref(), to_continue);
    }

    /// Sends the standard output of this state to `sink` instead of the
    /// process's: `print`, `io.write` and `io.stdout`, in the order they
    /// happen, and, with the `std` feature, the output of the child
    /// processes of `os.execute` and `io.popen(cmd, "w")`. A write arrives
    /// as one or more calls with arbitrary boundaries; nothing is buffered,
    /// so `io.stdout:flush()` and `setvbuf` only succeed. Without `std`,
    /// this is the only way to see the output.
    ///
    /// The output of a `"w"` pipe reaches `sink` when the Lua code writes
    /// to, flushes or closes that pipe, and `os.execute` delivers it before
    /// it returns. `io.popen(cmd, "r")` is unchanged.
    ///
    /// `sink` runs in the middle of a Lua call, so it must not re-enter this
    /// state. It should not call anything on the same `Lua`, for example
    /// through a shared `RefCell`, which would panic.
    ///
    /// ```
    /// use std::cell::RefCell;
    /// use std::rc::Rc;
    ///
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// let captured = Rc::new(RefCell::new(Vec::new()));
    /// let sink = Rc::clone(&captured);
    /// lua.set_stdout(move |bytes| sink.borrow_mut().extend_from_slice(bytes));
    /// lua.exec("print('hello', 1)").unwrap();
    /// # #[cfg(feature = "std")]
    /// # {
    /// lua.exec("io.write('a') io.stdout:write('b\\n')").unwrap();
    /// assert_eq!(captured.borrow().as_slice(), b"hello\t1\nab\n");
    /// # }
    /// # #[cfg(not(feature = "std"))]
    /// # assert_eq!(captured.borrow().as_slice(), b"hello\t1\n");
    /// ```
    pub fn set_stdout(&mut self, sink: impl FnMut(&[u8]) + 'static) {
        self.state.output = crate::vm::Output::Callback(crate::vm::WriteCallback::new(sink));
    }

    /// Sends the error output of this state to `sink` instead of the
    /// process's standard error: warnings, `io.stderr`, the prompt and
    /// messages of `debug.debug`, and, with the `std` feature, the error
    /// output of the child processes of `os.execute` and
    /// `io.popen(cmd, "w")`. It behaves as [`set_stdout`](Self::set_stdout),
    /// and `sink` must not re-enter this state either.
    ///
    /// ```
    /// use std::cell::RefCell;
    /// use std::rc::Rc;
    ///
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// let captured = Rc::new(RefCell::new(Vec::new()));
    /// let sink = Rc::clone(&captured);
    /// lua.set_stderr(move |bytes| sink.borrow_mut().extend_from_slice(bytes));
    /// lua.set_warnings(true);
    /// lua.exec("warn('careful')").unwrap();
    /// # #[cfg(feature = "std")]
    /// # {
    /// lua.exec("io.stderr:write('oops')").unwrap();
    /// assert_eq!(captured.borrow().as_slice(), b"Lua warning: careful\noops");
    /// # }
    /// # #[cfg(not(feature = "std"))]
    /// # assert_eq!(captured.borrow().as_slice(), b"Lua warning: careful\n");
    /// ```
    pub fn set_stderr(&mut self, sink: impl FnMut(&[u8]) + 'static) {
        self.state.warn_output =
            crate::vm::WarnOutput::Callback(crate::vm::WriteCallback::new(sink));
    }

    /// Makes this state read its standard input from `source` instead of
    /// the process's: `io.read`, `io.stdin`, `io.lines()` and `debug.debug`.
    /// Each call returns the next chunk, normally a line with its `\n`, of
    /// any size; an empty chunk asks again, and `None` is the end of the
    /// input. After `None`, `source` is not called again, as the end of a C
    /// stream is permanent; call `set_stdin` again to read more. Every read
    /// format works over the chunks as over a file with the same bytes.
    ///
    /// With the `std` feature, the child processes of `os.execute` then
    /// read from a null device. (`io.popen` is unaffected: a `"w"` pipe has
    /// its own input and a `"r"` pipe is unchanged.)
    ///
    /// `source` runs in the middle of a Lua call, so it must not re-enter
    /// this state.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// let mut lines = vec![b"42 rest\n".to_vec(), b"last".to_vec()].into_iter();
    /// lua.set_stdin(move || lines.next());
    /// # #[cfg(feature = "std")]
    /// assert_eq!(
    ///     lua.eval::<(i64, String, String)>("return io.read('n', 'l', 'a')").unwrap(),
    ///     (42, " rest".to_string(), "last".to_string())
    /// );
    /// ```
    pub fn set_stdin(&mut self, source: impl FnMut() -> Option<Vec<u8>> + 'static) {
        self.state.debug_input = crate::vm::Input::Callback(crate::vm::CallbackInput::new(source));
    }

    /// Makes this state ignore environment variables (`LUA_NOENV` in the
    /// registry, as the standalone interpreter's `-E` option): the package
    /// library takes `package.path` and `package.cpath` from its defaults
    /// when it is opened, and `require` ignores them. Call it before
    /// [`open_libs`](Self::open_libs).
    ///
    /// ```
    /// use rust_lua::{Lua, StdLib};
    ///
    /// let mut lua = Lua::empty();
    /// lua.set_no_environment();
    /// lua.open_libs([StdLib::Base, StdLib::Package]);
    /// assert_eq!(lua.load("return type(package.path)").eval::<String>().unwrap(), "string");
    /// ```
    pub fn set_no_environment(&mut self) {
        // The registry always exists, and a boolean can always be set.
        let _ = self
            .state
            .raw_set_str(self.state.registry, "LUA_NOENV", RawValue::Boolean(true));
    }

    /// A handle that interrupts the Lua code running in this state, from
    /// any thread (see [`InterruptHandle`]). Every handle of a state sets
    /// the same flag.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// let handle = lua.interrupt_handle();
    /// handle.interrupt();
    /// let error = lua.exec("while true do end").unwrap_err();
    /// assert_eq!(error.message(), "interrupted!");
    /// ```
    pub fn interrupt_handle(&self) -> InterruptHandle {
        InterruptHandle {
            flag: self.state.interrupt.clone(),
        }
    }

    /// A snapshot of the opcode execution histogram: how often this state
    /// ran each Lua instruction and each pair of consecutive instructions,
    /// since it was created or since [`reset_opcode_stats`](Self::reset_opcode_stats).
    /// Only with the `opcode-stats` Cargo feature; see [`OpcodeStats`].
    ///
    /// ```
    /// use rust_lua::Lua;
    /// use rust_lua::compile::opcodes::OpCode;
    ///
    /// let mut lua = Lua::new();
    /// lua.reset_opcode_stats();
    /// lua.exec("for i = 1, 100 do end")?;
    /// assert_eq!(lua.opcode_stats().count(OpCode::ForLoop), 100);
    /// # Ok::<(), rust_lua::Error>(())
    /// ```
    #[cfg(feature = "opcode-stats")]
    pub fn opcode_stats(&self) -> OpcodeStats {
        self.state.opcode_stats.clone()
    }

    /// Sets every counter of the opcode execution histogram to zero (see
    /// [`opcode_stats`](Self::opcode_stats)). Only with the `opcode-stats`
    /// Cargo feature.
    ///
    /// ```
    /// let mut lua = rust_lua::Lua::new();
    /// lua.exec("local x = 1")?;
    /// assert!(lua.opcode_stats().total() > 0);
    /// lua.reset_opcode_stats();
    /// assert_eq!(lua.opcode_stats().total(), 0);
    /// # Ok::<(), rust_lua::Error>(())
    /// ```
    #[cfg(feature = "opcode-stats")]
    pub fn reset_opcode_stats(&mut self) {
        self.state.opcode_stats = OpcodeStats::default();
    }

    /// Runs a full garbage collection. Values kept in Rust are roots, so
    /// they survive.
    ///
    /// ```
    /// use rust_lua::{Lua, Value};
    ///
    /// let mut lua = Lua::new();
    /// let value = lua.create_table().to_value();
    /// lua.collect_garbage();
    /// assert_eq!(value.type_name(), "table");
    /// ```
    pub fn collect_garbage(&mut self) {
        self.state.collect_garbage();
    }

    /// The estimated number of bytes currently used by this state's Lua
    /// heap and running thread buffers.
    ///
    /// This is the same estimate enforced by
    /// [`LuaBuilder::memory_limit`] (and reported in KiB by
    /// `collectgarbage("count")`). It does not include arena slab overhead,
    /// `Vec` doubling transients, or allocator metadata, so true process heap
    /// usage exceeds it by a bounded margin (measured on
    /// `riscv32imc-unknown-none-elf` at ~1.9x at rest and up to ~2.0x of the
    /// configured limit under growth spikes; see `docs/embedded.md`). A real
    /// failure of the global allocator still aborts.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// let before = lua.used_memory();
    /// lua.exec("big = string.rep('x', 8192)").unwrap();
    /// assert!(lua.used_memory() >= before + 8192);
    /// lua.exec("big = nil").unwrap();
    /// lua.collect_garbage();
    /// assert!(lua.used_memory() < before + 8192);
    /// ```
    pub fn used_memory(&self) -> usize {
        self.state.used_memory()
    }

    /// Starts loading a chunk from bytes, which are treated like the
    /// contents of a file (`luaL_loadfilex`): an optional UTF-8 BOM and a
    /// first line that starts with `#` are skipped, and what follows is a
    /// binary chunk (as written by `string.dump`, verified before it runs)
    /// or source text. The standard library's `load` does not skip the
    /// `#` line, as in the reference.
    ///
    /// The chunk is not compiled until it is run with
    /// [`Chunk::exec`](crate::Chunk::exec) or
    /// [`Chunk::eval`](crate::Chunk::eval).
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// let chunk = lua.load("return 1 + 1");
    /// assert_eq!(chunk.eval::<i64>().unwrap(), 2);
    ///
    /// // A script line and a precompiled chunk.
    /// assert_eq!(lua.load("#!/usr/bin/env lua\nreturn 3").eval::<i64>().unwrap(), 3);
    /// let dumped: Vec<u8> = lua.eval("return string.dump(load('return 4'))").unwrap();
    /// assert_eq!(lua.load(dumped).eval::<i64>().unwrap(), 4);
    /// ```
    pub fn load(&mut self, source: impl AsRef<[u8]>) -> Chunk<'_> {
        Chunk {
            lua: self,
            source: source.as_ref().to_vec(),
            name: b"=string".to_vec(),
            env: None,
        }
    }

    /// Starts loading a chunk from a file. Its name is `@path`, an optional
    /// UTF-8 BOM and a first line that starts with `#` are skipped, the
    /// rest is a binary or a text chunk, and a read failure has the
    /// reference's message (`luaL_loadfilex`).
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let dir = std::env::temp_dir();
    /// let path = dir.join(format!("rust-lua-embedding-{}.lua", std::process::id()));
    /// std::fs::write(&path, "return 21 * 2").unwrap();
    /// let mut lua = Lua::new();
    /// assert_eq!(lua.load_file(&path).unwrap().eval::<i64>().unwrap(), 42);
    /// std::fs::remove_file(path).unwrap();
    /// ```
    #[cfg(feature = "std")]
    pub fn load_file(&mut self, path: impl AsRef<std::path::Path>) -> Result<Chunk<'_>, Error> {
        let path = path.as_ref();
        let name = path.to_string_lossy().into_owned();
        let source =
            std::fs::read(path).map_err(|error| Error::from_file("open", &name, &error))?;
        let name = std::format!("@{name}").into_bytes();
        Ok(Chunk {
            lua: self,
            source,
            name,
            env: None,
        })
    }

    /// Compiles and runs a chunk of source text, discarding its results.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// lua.exec("print('hello')").unwrap();
    /// ```
    pub fn exec(&mut self, source: impl AsRef<[u8]>) -> Result<(), Error> {
        self.load(source).exec()
    }

    /// Compiles and runs a chunk of source text, converting its results to
    /// `T`.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// let (a, b) = lua.eval::<(i64, i64)>("return 1, 2").unwrap();
    /// assert_eq!((a, b), (1, 2));
    /// ```
    pub fn eval<T: FromLuaMulti>(&mut self, source: impl AsRef<[u8]>) -> Result<T, Error> {
        self.load(source).eval()
    }

    /// Closes the Lua state explicitly, running all pending finalizers.
    /// This is also called when the `Lua` object is dropped.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// lua.exec("t = setmetatable({}, {__gc = function() print('finalized') end})").unwrap();
    /// lua.close();
    /// ```
    pub fn close(mut self) {
        self.state.close_state();
    }
}

impl Drop for Lua {
    fn drop(&mut self) {
        self.state.close_state();
    }
}

/// A chunk that is being loaded, with its source name and optional
/// environment.
///
/// ```
/// use rust_lua::Lua;
///
/// let mut lua = Lua::new();
/// let env = lua.create_table();
/// env.set(&mut lua, "x", 42).unwrap();
///
/// let value: i64 = lua
///     .load("return x")
///     .set_name("=custom")
///     .set_environment(env)
///     .eval()
///     .unwrap();
/// assert_eq!(value, 42);
/// ```
pub struct Chunk<'lua> {
    lua: &'lua mut Lua,
    source: Vec<u8>,
    name: Vec<u8>,
    env: Option<Table>,
}

impl<'lua> Chunk<'lua> {
    /// Sets the chunk name used in error messages and tracebacks.
    ///
    /// The name has the reference format: `=name` for a literal name and
    /// `@file` for a file name. A name with neither prefix is treated as a
    /// literal name (it gets `=`).
    ///
    /// ```
    /// use rust_lua::{ErrorKind, Lua};
    ///
    /// let mut lua = Lua::new();
    /// let error = lua.load("local").set_name("=script").exec().unwrap_err();
    /// assert_eq!(error.kind(), ErrorKind::Syntax);
    /// assert!(error.message().starts_with("script:1:"));
    /// ```
    pub fn set_name(mut self, name: impl AsRef<[u8]>) -> Self {
        let mut name = name.as_ref().to_vec();
        if !name.starts_with(b"=") && !name.starts_with(b"@") {
            name.insert(0, b'=');
        }
        self.name = name;
        self
    }

    /// Sets the chunk's environment: the first upvalue (`_ENV`) of the
    /// chunk, so global accesses go to `env` instead of the globals table.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// let env = lua.create_table();
    /// env.set(&mut lua, "answer", 42).unwrap();
    /// let answer: i64 = lua.load("return answer").set_environment(env).eval().unwrap();
    /// assert_eq!(answer, 42);
    /// ```
    pub fn set_environment(mut self, env: Table) -> Self {
        self.env = Some(env);
        self
    }

    /// Compiles and runs the chunk, discarding its results.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// lua.load("x = 1").exec().unwrap();
    /// assert_eq!(lua.get_global::<i64>("x").unwrap(), 1);
    /// ```
    pub fn exec(self) -> Result<(), Error> {
        self.eval::<()>()
    }

    /// Compiles the chunk and returns its function, with the environment
    /// set by [`set_environment`](Self::set_environment). The function is
    /// rooted, so it stays valid as long as the [`Lua`] state.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// let function = lua.load("return 6 * 7").into_function().unwrap();
    /// assert_eq!(function.call::<i64>(&mut lua, ()).unwrap(), 42);
    /// ```
    pub fn into_function(self) -> Result<Function, Error> {
        self.split().map(|(function, _)| function)
    }

    /// Compiles and runs the chunk, converting its results to `T`. A
    /// runtime error carries a traceback.
    ///
    /// ```
    /// use rust_lua::{ErrorKind, Lua};
    ///
    /// let mut lua = Lua::new();
    /// let (a, b) = lua.load("return 1, 'two'").eval::<(i64, String)>().unwrap();
    /// assert_eq!((a, b.as_str()), (1, "two"));
    ///
    /// let error = lua.load("local t; return t.x").eval::<()>().unwrap_err();
    /// assert_eq!(error.kind(), ErrorKind::Runtime);
    /// assert_eq!(error.message(), "string:1: attempt to index a nil value (local 't')");
    /// ```
    pub fn eval<T: FromLuaMulti>(self) -> Result<T, Error> {
        let (function, lua) = self.split()?;
        function.call(lua, ())
    }

    /// Compiles the chunk and gives back the function and the state, so a
    /// caller can still use the state afterwards (the function does not
    /// borrow it).
    fn split(self) -> Result<(Function, &'lua mut Lua), Error> {
        let Chunk {
            lua,
            source,
            name,
            env,
        } = self;
        let proto = compile_chunk(&source, &name, lua.state.max_c_calls as usize)?;
        let env = match env {
            Some(env) => {
                env.check_lua(lua)?;
                Some(RawValue::Table(env.handle(lua)?))
            }
            None => None,
        };
        let function = lua.state.load_with_env(proto, env);
        let function = Function::from_raw(&lua.roots, RawValue::LuaFunction(function));
        Ok((function, lua))
    }
}

/// Loads a chunk like a file (`luaL_loadfilex`): skips a BOM and a `#`
/// first line, then undumps a binary chunk or compiles text with the
/// nesting limit `max_levels`.
fn compile_chunk(source: &[u8], name: &[u8], max_levels: usize) -> Result<Proto, Error> {
    let source = prepare_file_source(source);
    if is_binary(source.first()) {
        undump_with_limit(&source, name, max_levels)
            .map_err(|e| Error::from_load_message(e.message()))
    } else {
        #[cfg(feature = "compiler")]
        {
            compile_proto_chunk(&source, name, max_levels).map_err(Error::from_syntax)
        }
        #[cfg(not(feature = "compiler"))]
        {
            Err(Error::from_load_message(NO_COMPILER_MSG))
        }
    }
}

/// The body of a [`RustFunction`] created by the embedding API: its
/// [`closure`](RustFunction::closure) always replaces it.
fn no_body(_state: &mut State) -> Result<usize, crate::vm::LuaError> {
    unreachable!("a registered Rust function always has a closure")
}

/// `pmain` and `docall` of `lua.c` for [`Function::call_main`]: calls
/// upvalue 0 (the chunk) with the other upvalues as its arguments, in a
/// protected call whose message handler adds a traceback. Like
/// `lua.c`'s `pmain` it has two arguments (`argc` and `argv` there), so
/// the chunk runs at the same stack level and a `stack overflow` happens
/// at the same depth.
pub(super) fn main_function(state: &mut State) -> Result<usize, crate::vm::LuaError> {
    use crate::value::KStatus;

    let func = state.ci().func;
    let nargs = state.rust_upvalue_count().saturating_sub(1);
    let chunk = state.rust_upvalue(0)?;
    state.check_stack(nargs + 4)?;
    let handler = state
        .heap
        .alloc(RustFunction::new(crate::vm::traceback_handler));
    // The layout of `docall`: the handler under the chunk and its
    // arguments, at the same slots as in `lua.c`.
    state.thread.stack[func + 3] = RawValue::RustFunction(handler);
    state.thread.stack[func + 4] = chunk;
    for index in 0..nargs {
        state.thread.stack[func + 5 + index] = state.rust_upvalue(index + 1)?;
    }
    state.thread.top = func + 5 + nargs;
    match state.pcall_k(func + 4, -1, func + 3, None)? {
        KStatus::Error(status) => {
            let value = state.thread.stack[func + 4];
            Err(state.error_with_status(status, value))
        }
        // Without a continuation a yield is an error inside the chunk, so
        // `Yield` cannot reach here; treat it like a finished call.
        KStatus::Ok | KStatus::Yield => Ok(state.thread.top - (func + 4)),
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::String;

    use super::*;

    /// Precompiled by `luac5.5` (Lua 5.5.1) from:
    /// ```lua
    /// local a, b = ...
    /// local function add(x, y) return x + y end
    /// return add(a or 20, b or 22), type(print)
    /// ```
    const PRECOMPILED_ADD: &[u8] = &[
        0x1b, 0x4c, 0x75, 0x61, 0x55, 0x00, 0x19, 0x93, 0x0d, 0x0a, 0x1a, 0x0a, 0x04, 0x88, 0xa9,
        0xff, 0xff, 0x04, 0x78, 0x56, 0x34, 0x12, 0x08, 0x88, 0xa9, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x28, 0x77, 0xc0, 0x01, 0x00, 0x00, 0x00, 0x01,
        0x06, 0x10, 0x00, 0x53, 0x00, 0x00, 0x00, 0x50, 0x00, 0x00, 0x03, 0x4f, 0x01, 0x00, 0x00,
        0x80, 0x01, 0x02, 0x00, 0x43, 0x82, 0x00, 0x00, 0x38, 0x00, 0x00, 0x80, 0x01, 0x82, 0x09,
        0x80, 0xc3, 0x82, 0x01, 0x00, 0x38, 0x00, 0x00, 0x80, 0x81, 0x82, 0x0a, 0x80, 0xc4, 0x01,
        0x03, 0x02, 0x0b, 0x02, 0x00, 0x00, 0x8b, 0x02, 0x00, 0x01, 0x44, 0x02, 0x02, 0x00, 0xc6,
        0x01, 0x00, 0x01, 0xc6, 0x01, 0x01, 0x01, 0x02, 0x04, 0x05, 0x74, 0x79, 0x70, 0x65, 0x00,
        0x04, 0x06, 0x70, 0x72, 0x69, 0x6e, 0x74, 0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0x02, 0x02,
        0x02, 0x00, 0x03, 0x04, 0x00, 0x22, 0x01, 0x00, 0x01, 0x2e, 0x00, 0x01, 0x06, 0x48, 0x01,
        0x02, 0x00, 0x47, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x07, 0x3d, 0x73, 0x74, 0x64, 0x69,
        0x6e, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x02, 0x78, 0x00, 0x00, 0x04, 0x02,
        0x79, 0x00, 0x00, 0x04, 0x00, 0x00, 0x03, 0x10, 0x01, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x02, 0x61, 0x00, 0x02,
        0x10, 0x02, 0x62, 0x00, 0x02, 0x10, 0x04, 0x61, 0x64, 0x64, 0x00, 0x03, 0x10, 0x01, 0x05,
        0x5f, 0x45, 0x4e, 0x56, 0x00,
    ];

    /// Precompiled by `luac5.5` (Lua 5.5.1) from `return load("return 1")`.
    #[cfg(not(feature = "compiler"))]
    const PRECOMPILED_LOAD_TEXT: &[u8] = &[
        0x1b, 0x4c, 0x75, 0x61, 0x55, 0x00, 0x19, 0x93, 0x0d, 0x0a, 0x1a, 0x0a, 0x04, 0x88, 0xa9,
        0xff, 0xff, 0x04, 0x78, 0x56, 0x34, 0x12, 0x08, 0x88, 0xa9, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x28, 0x77, 0xc0, 0x01, 0x00, 0x00, 0x00, 0x01,
        0x02, 0x06, 0x00, 0x53, 0x00, 0x00, 0x00, 0x0b, 0x00, 0x00, 0x00, 0x83, 0x80, 0x00, 0x00,
        0x45, 0x00, 0x02, 0x01, 0x46, 0x00, 0x00, 0x01, 0x46, 0x00, 0x01, 0x01, 0x02, 0x04, 0x05,
        0x6c, 0x6f, 0x61, 0x64, 0x00, 0x04, 0x09, 0x72, 0x65, 0x74, 0x75, 0x72, 0x6e, 0x20, 0x31,
        0x00, 0x01, 0x01, 0x00, 0x00, 0x00, 0x07, 0x3d, 0x73, 0x74, 0x64, 0x69, 0x6e, 0x00, 0x06,
        0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x05, 0x5f, 0x45, 0x4e, 0x56, 0x00,
    ];

    /// Precompiled by `luac5.5` (Lua 5.5.1) from `while true do end`.
    const PRECOMPILED_SPIN: &[u8] = &[
        0x1b, 0x4c, 0x75, 0x61, 0x55, 0x00, 0x19, 0x93, 0x0d, 0x0a, 0x1a, 0x0a, 0x04, 0x88, 0xa9,
        0xff, 0xff, 0x04, 0x78, 0x56, 0x34, 0x12, 0x08, 0x88, 0xa9, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x28, 0x77, 0xc0, 0x01, 0x00, 0x00, 0x00, 0x01,
        0x02, 0x03, 0x00, 0x53, 0x00, 0x00, 0x00, 0x38, 0xff, 0xff, 0x7f, 0x46, 0x00, 0x01, 0x01,
        0x00, 0x01, 0x01, 0x00, 0x00, 0x00, 0x07, 0x3d, 0x73, 0x74, 0x64, 0x69, 0x6e, 0x00, 0x03,
        0x01, 0x00, 0x00, 0x00, 0x00, 0x01, 0x05, 0x5f, 0x45, 0x4e, 0x56, 0x00,
    ];

    #[test]
    fn runs_precompiled_luac_chunk_with_or_without_compiler() {
        let mut lua = Lua::new();
        let (sum, print_type): (i64, String) = lua.load(PRECOMPILED_ADD).eval().unwrap();
        assert_eq!(sum, 42);
        assert_eq!(print_type, "function");

        let func = lua.load(PRECOMPILED_ADD).into_function().unwrap();
        let (sum, _): (i64, String) = func.call(&mut lua, (10i64, 32i64)).unwrap();
        assert_eq!(sum, 42);
    }

    #[test]
    fn interrupt_handle_works_without_debug_library_or_compiler() {
        let mut lua = Lua::empty();
        let handle = lua.interrupt_handle();
        handle.interrupt();
        let error = lua.load(PRECOMPILED_SPIN).exec().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Runtime);
        assert_eq!(error.message(), "interrupted!");
    }

    #[test]
    fn disabled_stdlib_variants_are_noops() {
        let mut lua = Lua::new();
        assert_ne!(
            lua.get_global::<Value>("print").unwrap(),
            Value::Nil,
            "base library is always present"
        );
        let checks = [
            ("package", cfg!(feature = "lib-package")),
            ("coroutine", cfg!(feature = "lib-coroutine")),
            ("string", cfg!(feature = "lib-string")),
            ("table", cfg!(feature = "lib-table")),
            ("math", cfg!(feature = "lib-math")),
            ("utf8", cfg!(feature = "lib-utf8")),
            ("debug", cfg!(feature = "lib-debug")),
            ("io", cfg!(feature = "std")),
            ("os", cfg!(feature = "std")),
        ];
        for (name, enabled) in checks {
            let value = lua.get_global::<Value>(name).unwrap();
            assert_eq!(
                value != Value::Nil,
                enabled,
                "global '{name}' expected enabled={enabled}"
            );
        }
    }

    #[cfg(not(feature = "compiler"))]
    #[test]
    fn text_chunks_fail_with_syntax_error_without_compiler() {
        let mut lua = Lua::new();
        let error = lua.load("return 1 + 1").eval::<i64>().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Syntax);
        assert!(error.message().contains("compiler"), "{}", error.message());

        let (loaded, msg): (Value, String) = lua.load(PRECOMPILED_LOAD_TEXT).eval().unwrap();
        assert_eq!(loaded, Value::Nil);
        assert!(msg.contains("compiler"), "{msg}");
    }
}
