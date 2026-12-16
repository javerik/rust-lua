//! The virtual machine: runs the bytecode of the compiler
//! ([`compile`](crate::compile)) with the semantics of Lua 5.5.
//!
//! A port of the reference, function by function: `lvm.c` (the interpreter
//! loop and the operations), `ldo.c` (stack, calls and errors), `ltm.c`
//! (metamethods), `lfunc.c` (closures and upvalues) and the error parts of
//! `ldebug.c`. Each ported function names its reference counterpart in its
//! documentation. The VM is crate-internal; the embedding API (#9) wraps
//! it. `docs/vm.md` describes the design, the limits and the known
//! deviations from the reference.
//!
//! # Structure
//!
//! - `mod.rs`: the [`State`] (global state and the running thread), loading
//!   a prototype ([`State::load`]), the entry point
//!   ([`State::call_function`]) and protected calls.
//! - `gc.rs`: the collector's safe points, roots and finalizer calls
//!   (`luaC_checkGC`, `GCTM`, `luaC_freeallobjects`).
//! - `stack.rs`: stack growth and limits.
//! - `call.rs`: calls and returns (`ldo.c`), varargs.
//! - `execute.rs`: the interpreter loop (`luaV_execute`) and `for` loops.
//! - `ops.rs`: comparison, concatenation and length (`lvm.c`).
//! - `meta.rs`: what happens when an operation needs a metamethod (`ltm.c`).
//! - `close.rs`: upvalues and to-be-closed variables (`lfunc.c`).
//! - `debug.rs`: positions, error messages with variable descriptions,
//!   frame information and tracebacks (`ldebug.c`, `luaL_traceback`).
//! - `hook.rs`: debug hooks and interrupts (`luaD_hook`, `luaG_traceexec`).
//! - `dblib.rs`: the `debug` library (`ldblib.c`, #15).
//! - `error.rs`: [`LuaError`], protected calls, message handlers and
//!   continuations (`ldo.c`).
//! - `coroutine.rs`: switching threads, resuming and closing coroutines
//!   (`lua_resume`, `lua_closethread`).
//! - `corolib.rs`: the `coroutine` library (`lcorolib.c`).
//! - `strlib/`: the `string` library (`lstrlib.c`).
//! - `baselib.rs`: the base library (`lbaselib.c`, #10).
//! - `loadlib.rs`: the package library (`loadlib.c`, #10).
//! - `iolib.rs`, `oslib.rs`: the `io` and `os` libraries (`liolib.c`,
//!   `loslib.c`, #13), only with the `std` feature.
//! - `lauxlib.rs`: the `lauxlib.c` helpers the libraries share (#10).
//! - `chunkload.rs`: loading text and binary chunks for `load`/`loadfile`
//!   (#10); only files skip a BOM and a `#` first line (#55).
//! - `builtins.rs`: the primitives `print`, `assert`, `pcall`, `xpcall`
//!   and `error`, and the `lauxlib.c` error helpers.
//!
//! # Execution model
//!
//! As in the reference, a call from Lua to Lua pushes a [`CallInfo`] and
//! continues in the same run of [`State::execute`], so Lua recursion does not
//! use the Rust stack. Metamethods (#36), iterators of generic `for` loops
//! and Rust functions that call Lua re-enter `execute` through
//! [`State::call`], which counts the nesting against [`LUAI_MAXCCALLS`].
//! Errors are `Result::Err` values that propagate up to the nearest
//! protected call ([`State::protected`]); see `error.rs` for errors,
//! message handlers, and how continuations let a yield (#8) unwind the
//! Rust stack and resume the frames later.
//!
//! # Garbage collection
//!
//! The collector runs at the reference's safe points (`luaC_checkGC`):
//! `OP_NEWTABLE`, `OP_CONCAT`, `OP_CLOSURE`, vararg tables, calls of Rust
//! functions (like Lua 5.4) and error messages. The roots are the registry,
//! the running thread (its stack up to the highest frame top, and its open
//! upvalues), the interned metamethod names and [`State::rust_roots`]. In
//! tests, `gc_stress` collects at every safe point. See `gc.rs`.

mod baselib;
mod builtins;
mod call;
mod chunkload;
mod close;
#[cfg(feature = "lib-coroutine")]
mod corolib;
mod coroutine;
#[cfg(feature = "lib-debug")]
mod dblib;
mod debug;
mod error;
mod execute;
#[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
pub(crate) use execute::Frame;
mod gc;
mod hook;
#[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
pub(crate) mod hotloop;
#[cfg(feature = "std")]
mod iolib;
mod lauxlib;
#[cfg(feature = "lib-package")]
mod loadlib;
#[cfg(feature = "lib-math")]
mod mathlib;
mod meta;
mod ops;
#[cfg(feature = "std")]
mod oslib;
pub(crate) mod stack;
#[cfg(feature = "opcode-stats")]
mod stats;
#[cfg(feature = "lib-string")]
mod strlib;
#[cfg(feature = "lib-table")]
mod tablib;
#[cfg(all(test, feature = "compiler", feature = "libs"))]
mod tests;
#[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
mod threaded;
#[cfg(feature = "lib-utf8")]
mod utf8lib;

pub(crate) use debug::ValueRef;
pub(crate) use error::{LuaError, STALE_MESSAGE, Status};
pub(crate) use stack::{BASIC_STACK_SIZE, LUA_MINSTACK, LUAI_MAXSTACK};
#[cfg(feature = "opcode-stats")]
pub use stats::OpcodeStats;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;

use crate::atomics::{Arc, AtomicBool};

use crate::compile::Proto;
use crate::compile::opcodes::TagMethod;
use crate::compile::proto::Constant;
use crate::heap::{Gc, Heap, HeapConfig, StaleHandle};
use crate::number::push_number;
use crate::table::{Table, TableError};
use crate::value::{
    CallInfo, LuaFunction, LuaProto, LuaString, ProtoData, RustFn, RustFunction, Thread, Upvalue,
    Value,
};
use debug::as_number;

/// The default (and maximum) limit of nested calls that use the Rust stack
/// (`LUAI_MAXCCALLS`).
pub(crate) const LUAI_MAXCCALLS: u32 = 200;

/// The minimum configurable limit of nested calls that use the Rust stack.
pub(crate) const MIN_C_CALLS: u32 = 20;

/// The number of metamethod events (`TM_N`).
pub(crate) const TM_N: usize = TagMethod::ALL.len();

/// The registry index of the main thread (`LUA_RIDX_MAINTHREAD`). In Lua
/// 5.5 `registry[1]` is `false` (`init_registry`).
pub(crate) const RIDX_MAINTHREAD: i64 = 3;

/// The registry index of the globals table (`LUA_RIDX_GLOBALS`).
pub(crate) const RIDX_GLOBALS: i64 = 2;

/// The boxed closure of a [`WriteCallback`].
type WriteFn = alloc::boxed::Box<dyn FnMut(&[u8])>;

/// A callback that receives bytes written to a standard stream.
pub(crate) struct WriteCallback(WriteFn);

impl WriteCallback {
    /// Wraps `f`.
    pub(crate) fn new(f: impl FnMut(&[u8]) + 'static) -> Self {
        WriteCallback(alloc::boxed::Box::new(f))
    }

    /// Passes `bytes` to the callback.
    #[inline]
    pub(crate) fn call(&mut self, bytes: &[u8]) {
        (self.0)(bytes);
    }
}

impl core::fmt::Debug for WriteCallback {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("WriteCallback")
    }
}

/// Standard input read from a callback, one chunk at a time; the bytes of
/// a chunk that a read does not consume wait for the next read.
pub(crate) struct CallbackInput {
    read: alloc::boxed::Box<dyn FnMut() -> Option<Vec<u8>>>,
    /// The current chunk, consumed from `pos`.
    chunk: Vec<u8>,
    pos: usize,
    /// The callback returned `None`; it is not called again (the end of
    /// file of a C stream is sticky as well).
    eof: bool,
}

impl CallbackInput {
    /// Wraps `read`.
    pub(crate) fn new(read: impl FnMut() -> Option<Vec<u8>> + 'static) -> Self {
        CallbackInput {
            read: alloc::boxed::Box::new(read),
            chunk: Vec::new(),
            pos: 0,
            eof: false,
        }
    }

    /// The unread bytes of the current chunk, asking the callback for the
    /// next chunk if there are none (and again after an empty one); empty
    /// only at the end of the input.
    fn fill(&mut self) -> &[u8] {
        while self.pos == self.chunk.len() && !self.eof {
            match (self.read)() {
                Some(chunk) => {
                    self.chunk = chunk;
                    self.pos = 0;
                }
                None => self.eof = true,
            }
        }
        &self.chunk[self.pos..]
    }

    /// Consumes `n` of the bytes [`fill`](Self::fill) returned.
    fn consume(&mut self, n: usize) {
        self.pos += n;
    }
}

impl core::fmt::Debug for CallbackInput {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CallbackInput")
            .field("unread", &(self.chunk.len() - self.pos))
            .field("eof", &self.eof)
            .finish_non_exhaustive()
    }
}

/// Where `print` writes.
#[derive(Debug)]
pub(crate) enum Output {
    /// The process's standard output.
    #[cfg(feature = "std")]
    Stdout,
    /// A buffer, for tests and for builds without `std`.
    Buffer(Vec<u8>),
    /// A callback (`Lua::set_stdout`).
    Callback(WriteCallback),
}

impl Output {
    /// Writes `bytes`, ignoring I/O errors as `print` does.
    pub(crate) fn write(&mut self, bytes: &[u8]) {
        match self {
            #[cfg(feature = "std")]
            Output::Stdout => {
                use std::io::Write;
                let _ = std::io::stdout().write_all(bytes);
            }
            Output::Buffer(buf) => buf.extend_from_slice(bytes),
            Output::Callback(f) => f.call(bytes),
        }
    }

    /// Flushes the output.
    pub(crate) fn flush(&mut self) {
        match self {
            #[cfg(feature = "std")]
            Output::Stdout => {
                use std::io::Write;
                let _ = std::io::stdout().flush();
            }
            Output::Buffer(_) | Output::Callback(_) => {}
        }
    }
}

// Not derivable: the default variant depends on the `std` feature.
#[allow(clippy::derivable_impls)]
impl Default for Output {
    fn default() -> Self {
        #[cfg(feature = "std")]
        {
            Output::Stdout
        }
        #[cfg(not(feature = "std"))]
        {
            Output::Buffer(Vec::new())
        }
    }
}

/// Where warnings go (`lua_writestringerror`): standard error, or a buffer
/// for tests and for builds without `std`.
#[derive(Debug)]
pub(crate) enum WarnOutput {
    /// The process's standard error.
    #[cfg(feature = "std")]
    Stderr,
    /// A buffer, for tests and for builds without `std`.
    Buffer(Vec<u8>),
    /// A callback (`Lua::set_stderr`).
    Callback(WriteCallback),
}

impl WarnOutput {
    /// Writes `bytes`, ignoring I/O errors.
    pub(crate) fn write(&mut self, bytes: &[u8]) {
        match self {
            #[cfg(feature = "std")]
            WarnOutput::Stderr => {
                use std::io::Write;
                let _ = std::io::stderr().write_all(bytes);
            }
            WarnOutput::Buffer(buf) => buf.extend_from_slice(bytes),
            WarnOutput::Callback(f) => f.call(bytes),
        }
    }
}

// Not derivable: the default variant depends on the `std` feature.
#[allow(clippy::derivable_impls)]
impl Default for WarnOutput {
    fn default() -> Self {
        #[cfg(feature = "std")]
        {
            WarnOutput::Stderr
        }
        #[cfg(not(feature = "std"))]
        {
            WarnOutput::Buffer(Vec::new())
        }
    }
}

/// Where `debug.debug` and `io.stdin` read: standard input, a callback, or
/// a buffer for tests and for builds without `std` (empty there, so
/// `debug.debug` returns at once).
#[derive(Debug)]
pub(crate) enum Input {
    /// The process's standard input.
    #[cfg(feature = "std")]
    Stdin,
    /// A buffer, read from the front.
    Buffer(alloc::collections::VecDeque<u8>),
    /// A callback (`Lua::set_stdin`).
    Callback(CallbackInput),
}

impl Input {
    /// Reads a line of at most `max - 1` bytes, with its newline if it fits
    /// (`fgets`), or `None` at the end of the input.
    pub(crate) fn read_line(&mut self, max: usize) -> Option<Vec<u8>> {
        let limit = max.saturating_sub(1);
        let mut line = Vec::new();
        match self {
            #[cfg(feature = "std")]
            Input::Stdin => {
                use std::io::{BufRead, Read};
                let stdin = std::io::stdin();
                let mut lock = stdin.lock().take(limit as u64);
                lock.read_until(b'\n', &mut line).ok()?;
            }
            Input::Buffer(buf) => {
                while line.len() < limit {
                    let Some(c) = buf.pop_front() else { break };
                    line.push(c);
                    if c == b'\n' {
                        break;
                    }
                }
            }
            Input::Callback(input) => {
                while line.len() < limit {
                    let room = limit - line.len();
                    let available = input.fill();
                    if available.is_empty() {
                        break;
                    }
                    let take = available
                        .iter()
                        .take(room)
                        .position(|&c| c == b'\n')
                        .map_or(available.len().min(room), |i| i + 1);
                    line.extend_from_slice(&available[..take]);
                    input.consume(take);
                    if line.last() == Some(&b'\n') {
                        break;
                    }
                }
            }
        }
        (!line.is_empty()).then_some(line)
    }

    /// Calls `f` with the bytes available for reading, waiting for some,
    /// or with an empty slice at the end of the input; `f` returns how
    /// many of them it consumed. The bytes of standard input stay in its
    /// buffer, so `io.read` and `debug.debug` share it.
    #[cfg(feature = "std")]
    pub(crate) fn scan(&mut self, f: &mut dyn FnMut(&[u8]) -> usize) -> std::io::Result<()> {
        match self {
            Input::Stdin => {
                use std::io::BufRead;
                let mut lock = std::io::stdin().lock();
                let buf = loop {
                    match lock.fill_buf() {
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        r => break r?,
                    }
                };
                let n = f(buf);
                lock.consume(n);
            }
            Input::Buffer(buf) => {
                let n = f(buf.make_contiguous());
                buf.drain(..n);
            }
            Input::Callback(input) => {
                let n = f(input.fill());
                input.consume(n);
            }
        }
        Ok(())
    }
}

// Not derivable: the default variant depends on the `std` feature.
#[allow(clippy::derivable_impls)]
impl Default for Input {
    fn default() -> Self {
        #[cfg(feature = "std")]
        {
            Input::Stdin
        }
        #[cfg(not(feature = "std"))]
        {
            Input::Buffer(alloc::collections::VecDeque::new())
        }
    }
}

/// A value kept alive by Rust code outside every Lua stack, and the token
/// that removes it again from [`RustRoots`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RootId(usize);

#[derive(Debug, Default)]
struct RootList {
    /// One slot per live root; freed slots are `None` and reused.
    slots: Vec<Option<Value>>,
    /// Indices of the `None` slots.
    free: Vec<usize>,
}

/// The registry of values that Rust code keeps alive (the `extra` roots of
/// the collector). The embedding API (#9) shares it: the public value types
/// hold a clone and register themselves when they are created and remove
/// themselves when they are dropped.
#[derive(Debug, Default, Clone)]
pub(crate) struct RustRoots {
    inner: Rc<RefCell<RootList>>,
}

impl RustRoots {
    /// Keeps `value` alive until the root is removed.
    pub(crate) fn add(&self, value: Value) -> RootId {
        let mut roots = self.inner.borrow_mut();
        let id = match roots.free.pop() {
            Some(id) => {
                roots.slots[id] = Some(value);
                id
            }
            None => {
                roots.slots.push(Some(value));
                roots.slots.len() - 1
            }
        };
        RootId(id)
    }

    /// Stops keeping the value of `id` alive.
    pub(crate) fn remove(&self, id: RootId) {
        let mut roots = self.inner.borrow_mut();
        if let Some(slot) = roots.slots.get_mut(id.0) {
            if slot.take().is_some() {
                roots.free.push(id.0);
            }
        }
    }

    /// Appends the live root values to `out`, for a collection.
    pub(crate) fn extend_values(&self, out: &mut Vec<Value>) {
        out.extend(self.inner.borrow().slots.iter().flatten().copied());
    }

    /// Whether two registries are the same one, that is, whether two handles
    /// belong to the same state.
    pub(crate) fn same(&self, other: &RustRoots) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }
}

/// Slots of [`FastFns::slots`].
pub(crate) const FAST_FN_SLOTS: usize = 128;

/// What the interpreters need to run built-ins in place (#149).
#[derive(Debug)]
pub(crate) struct FastFns {
    /// The interned type names, `TYPE_NAMES` in order (`type`).
    pub(crate) type_names: [Gc<LuaString>; 8],
    /// The built-ins `OP_CALL` may run in place, at their arena index: a
    /// bounds check and a handle compare find them without reading the
    /// heap, and a collected function's handle no longer matches. The
    /// standard libraries make their functions first, so the built-ins'
    /// indices are small; one past the end takes the general call.
    pub(crate) slots: [Option<(Gc<RustFunction>, crate::value::FastFn)>; FAST_FN_SLOTS],
    /// The metamethod names and their hashes, as [`State::tm_names`] and
    /// [`State::tm_hashes`], for metamethods the threaded interpreter calls
    /// itself (#150).
    pub(crate) tm: [(Gc<LuaString>, u32); TM_N],
    /// [`State::max_c_calls`], for the same calls.
    pub(crate) max_c_calls: u32,
}

/// A Lua state: the global state (`global_State`) and the running thread
/// (`lua_State`).
#[derive(Debug)]
pub(crate) struct State {
    pub(crate) heap: Heap,
    /// The registry (`l_registry`): the main thread at
    /// [`RIDX_MAINTHREAD`] and the globals at [`RIDX_GLOBALS`].
    pub(crate) registry: Gc<Table>,
    /// The globals table, also in the registry.
    pub(crate) globals: Gc<Table>,
    /// The metamethod names (`tmname`, `luaT_init`), in [`TagMethod`]
    /// order. They are roots, so they are never collected.
    pub(crate) tm_names: [Gc<LuaString>; TM_N],
    /// The basic type names and the built-ins `OP_CALL` may run in place
    /// (#149).
    pub(crate) fast_fns: FastFns,
    /// Precomputed short-string hashes for [`tm_names`](Self::tm_names).
    pub(crate) tm_hashes: [u32; TM_N],
    /// Preallocated `not enough memory` string (`memerrmsg` of
    /// `global_State`), rooted so raising OOM never allocates.
    pub(crate) mem_err_msg: Gc<LuaString>,
    /// Per-type metatables (`global_State::mt`); object metatables live on tables/userdata.
    pub(crate) type_metatables: [Option<Gc<Table>>; 9],
    /// Per-Rust-type metatables for public embedding userdata (`TypeId` →
    /// metatable), traced as roots (#96).
    pub(crate) userdata_metatables: BTreeMap<core::any::TypeId, Gc<Table>>,
    /// Where `print` writes.
    pub(crate) output: Output,
    /// Where `warn` writes.
    pub(crate) warn_output: WarnOutput,
    /// Whether warnings are on (`@on`/`@off`).
    pub(crate) warnings_on: bool,
    /// Whether the last warning asked for a continuation (`tocont`).
    pub(crate) warning_cont: bool,
    /// Whether automatic collection is running (`collectgarbage("stop")`).
    pub(crate) gc_running: bool,
    /// Whether the state is closing (`lua_close` reached
    /// `luaC_freeallobjects`, `GCSTPCLS`): no object is marked for
    /// finalization any more and the collector is stopped.
    pub(crate) closed: bool,
    /// Whether a [`State::close_state`] ran to its end, so a later one (such
    /// as `Drop` after `Lua::close`) does nothing.
    pub(crate) close_finished: bool,
    /// Whether a finalizer is running (`GCSTPGC`): collection is stopped
    /// and `collectgarbage` fails, whatever the user's `stop`/`restart`.
    pub(crate) gc_in_finalizer: bool,
    /// Whether an emergency collection is running (`g->gcemergency`):
    /// prevents re-entering emergency collection and skips finalizers.
    pub(crate) gc_emergency: bool,
    /// The running thread: its stack, frames and C-call counts. Its heap
    /// object is [`thread_ref`](Self::thread_ref), which is empty while
    /// the thread runs; the threads that are not running live in their
    /// heap objects (see `coroutine.rs`).
    pub(crate) thread: Thread,
    /// The limit of nested calls that use the Rust stack
    /// ([`MIN_C_CALLS`]..=[`LUAI_MAXCCALLS`]). Also bounds parser,
    /// binary-chunk undump, and pattern-matcher recursion.
    pub(crate) max_c_calls: u32,
    /// The largest Lua stack size in slots
    /// ([`BASIC_STACK_SIZE`]..=[`LUAI_MAXSTACK`]).
    pub(crate) max_lua_stack: usize,
    /// The error object of a [`Status::Runtime`] or
    /// [`Status::ErrorHandling`] error currently unwinding the Rust stack.
    pub(crate) error_value: Value,
    /// The running thread.
    pub(crate) thread_ref: Gc<Thread>,
    /// The main thread.
    pub(crate) main_thread: Gc<Thread>,
    /// The threads that resumed the running one, the innermost last. They
    /// are roots, and each gets the control back when the thread it
    /// resumed yields or ends.
    pub(crate) resumers: Vec<Gc<Thread>>,
    /// Resume boundaries for coroutines entered flat inside `State::execute_from`
    /// (#162), parallel to the flat tail of [`resumers`](Self::resumers). Each
    /// `execute_protected` run owns entries from its `resume_base` up.
    #[cfg(all(
        not(debug_assertions),
        not(feature = "opcode-stats"),
        feature = "lib-coroutine"
    ))]
    pub(crate) flat_resumes: Vec<execute::FlatResume>,
    /// Values that Rust code keeps alive outside any Lua stack (roots of
    /// the collector), for the embedding API (#9).
    pub(crate) rust_roots: RustRoots,
    /// The extra root values of the last collector step (`State::with_roots`),
    /// kept so that a step does not allocate them again.
    pub(crate) gc_extra_roots: Vec<Value>,
    /// The thread roots of the last collector step, kept for the same reason.
    pub(crate) gc_thread_roots: Vec<Gc<Thread>>,
    /// Set by the embedding API's interrupt handle, from any thread: the
    /// running Lua code fails with `interrupted!` at its next hook check
    /// (`hook.rs`).
    pub(crate) interrupt: Arc<AtomicBool>,
    /// Where `debug.debug` and `io.stdin` read.
    pub(crate) debug_input: Input,
    /// The files the `io` library opened, for flushing them all on
    /// `os.exit` and `io.popen` (`fflush(NULL)`). Not roots: the handles of
    /// collected files are stale and skipped.
    #[cfg(feature = "std")]
    pub(crate) io_files: Vec<Gc<crate::value::Userdata>>,
    /// The opcode execution histogram (`opcode-stats` feature), counted by
    /// [`State::execute`] for every coroutine and re-entry of this state.
    #[cfg(feature = "opcode-stats")]
    pub(crate) opcode_stats: OpcodeStats,
    /// Reusable prototype cache for [`State::execute`], shared across
    /// coroutine resumes and re-entries and cleared on garbage collection.
    pub(crate) proto_cache: Box<[Option<execute::CachedProto>; execute::PROTO_CACHE_SIZE]>,
    /// Direct-mapped closure cache for the fast interpreter (#148), cleared on
    /// garbage collection and whenever `debug.upvaluejoin` mutates upvalues.
    #[cfg(not(feature = "opcode-stats"))]
    pub(crate) closure_cache: Box<[Option<execute::CachedClosure>; execute::CLOSURE_CACHE_SIZE]>,
    /// One bit per populated [`Self::closure_cache`] slot, so clearing the
    /// cache at a collector step visits only those slots.
    #[cfg(not(feature = "opcode-stats"))]
    pub(crate) closure_cache_filled: u128,
    /// One bit per populated [`Self::proto_cache`] slot, for the same reason.
    pub(crate) proto_cache_filled: u64,
    /// Per `closure_cache` slot, the last Lua function that
    /// `State::call_lua_fresh` found outside the cache: its second miss caches
    /// it (#116). Only compared, so it keeps nothing alive; a collected
    /// function's handle never matches a new one.
    #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
    pub(crate) fresh_miss: Box<[Option<Gc<LuaFunction>>; execute::CLOSURE_CACHE_SIZE]>,
    /// Collect at every safe point, to find missing roots.
    #[cfg(test)]
    pub(crate) gc_stress: bool,
    /// Run one bounded collection step at every safe point, to find
    /// missing write barriers.
    #[cfg(test)]
    pub(crate) gc_step_stress: bool,
}

impl Default for State {
    fn default() -> Self {
        Self::new(HeapConfig::default())
    }
}

impl State {
    /// A new state with an empty globals table (`lua_newstate`,
    /// `f_luaopen`) and the standard libraries that exist: the base
    /// library, the package library and `coroutine` (when enabled).
    pub(crate) fn new(config: HeapConfig) -> Self {
        let mut state = Self::bare(config);
        baselib::open(&mut state);
        #[cfg(feature = "lib-package")]
        loadlib::open(&mut state);
        #[cfg(feature = "lib-coroutine")]
        corolib::open(&mut state);
        state
    }

    /// A state with an empty globals table and no library at all, for the
    /// embedding API's bare constructor (`Lua::empty`).
    pub(crate) fn bare(config: HeapConfig) -> Self {
        let mut heap = Heap::new(config);
        let registry = heap.alloc(Table::with_capacity(RIDX_MAINTHREAD as usize, 0));
        let globals = heap.alloc(Table::new());
        let main_thread = heap.alloc(Thread::default());
        let tm_names = TagMethod::ALL.map(|tm| {
            let s = heap.new_string(tm_name(tm).as_bytes());
            heap.fix_string(s);
            s
        });
        let tm_hashes = tm_names.map(|s| heap.get(s).map_or(0, LuaString::hash));
        let type_names = crate::value::TYPE_NAMES.map(|name| {
            let s = heap.new_string(name.as_bytes());
            heap.fix_string(s);
            s
        });
        let mem_err_msg = heap.new_string(b"not enough memory");
        heap.fix_string(mem_err_msg);
        let mut thread = Thread::with_base_frame();
        // The main thread can never yield (`incnny` in `lua_newstate`).
        thread.nny = 1;
        heap.sync_running_thread(&thread);
        let mut state = State {
            heap,
            registry,
            globals,
            tm_names,
            tm_hashes,
            fast_fns: FastFns {
                type_names,
                slots: [None; FAST_FN_SLOTS],
                tm: core::array::from_fn(|i| (tm_names[i], tm_hashes[i])),
                max_c_calls: LUAI_MAXCCALLS,
            },
            mem_err_msg,
            type_metatables: [None; 9],
            userdata_metatables: BTreeMap::new(),
            output: Output::default(),
            warn_output: WarnOutput::default(),
            warnings_on: true,
            warning_cont: false,
            gc_running: true,
            closed: false,
            close_finished: false,
            gc_in_finalizer: false,
            gc_emergency: false,
            thread,
            max_c_calls: LUAI_MAXCCALLS,
            max_lua_stack: LUAI_MAXSTACK,
            error_value: Value::Nil,
            thread_ref: main_thread,
            main_thread,
            resumers: Vec::new(),
            #[cfg(all(
                not(debug_assertions),
                not(feature = "opcode-stats"),
                feature = "lib-coroutine"
            ))]
            flat_resumes: Vec::new(),
            rust_roots: RustRoots::default(),
            gc_extra_roots: Vec::new(),
            gc_thread_roots: Vec::new(),
            interrupt: Arc::default(),
            debug_input: Input::default(),
            #[cfg(feature = "std")]
            io_files: Vec::new(),
            #[cfg(feature = "opcode-stats")]
            opcode_stats: OpcodeStats::default(),
            proto_cache: Box::new([const { None }; execute::PROTO_CACHE_SIZE]),
            #[cfg(not(feature = "opcode-stats"))]
            closure_cache: Box::new([const { None }; execute::CLOSURE_CACHE_SIZE]),
            #[cfg(not(feature = "opcode-stats"))]
            closure_cache_filled: 0,
            proto_cache_filled: 0,
            #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
            fresh_miss: Box::new([None; execute::CLOSURE_CACHE_SIZE]),
            #[cfg(test)]
            gc_stress: false,
            #[cfg(test)]
            gc_step_stress: false,
        };
        state.raw_set_int(registry, 1, Value::Boolean(false));
        state.raw_set_int(registry, RIDX_MAINTHREAD, Value::Thread(main_thread));
        state.raw_set_int(registry, RIDX_GLOBALS, Value::Table(globals));
        state
    }

    /// Opens the base library, which registers its functions in the globals
    /// table (`luaopen_base`).
    pub(crate) fn open_base(&mut self) {
        baselib::open(self);
    }

    /// Opens the package library (`luaopen_package`).
    #[cfg(feature = "lib-package")]
    pub(crate) fn open_package(&mut self) {
        loadlib::open(self);
    }

    /// Opens the `coroutine` library (`luaopen_coroutine`).
    #[cfg(feature = "lib-coroutine")]
    pub(crate) fn open_coroutine(&mut self) {
        corolib::open(self);
    }

    /// Opens the `string` library (`luaopen_string`).
    #[cfg(feature = "lib-string")]
    pub(crate) fn open_string(&mut self) {
        strlib::open(self);
    }

    /// Opens the `table` library (`luaopen_table`).
    #[cfg(feature = "lib-table")]
    pub(crate) fn open_table(&mut self) {
        tablib::open(self);
    }

    /// Opens the `math` library (`luaopen_math`).
    #[cfg(feature = "lib-math")]
    pub(crate) fn open_math(&mut self) {
        mathlib::open(self);
    }

    /// Opens the `utf8` library (`luaopen_utf8`).
    #[cfg(feature = "lib-utf8")]
    pub(crate) fn open_utf8(&mut self) {
        utf8lib::open(self);
    }

    /// Opens the `debug` library (`luaopen_debug`).
    #[cfg(feature = "lib-debug")]
    pub(crate) fn open_debug(&mut self) {
        dblib::open(self);
    }

    /// Opens the `io` library (`luaopen_io`).
    #[cfg(feature = "std")]
    pub(crate) fn open_io(&mut self) {
        iolib::open(self);
    }

    /// Opens the `os` library (`luaopen_os`).
    #[cfg(feature = "std")]
    pub(crate) fn open_os(&mut self) {
        oslib::open(self);
    }

    fn raw_set_int(&mut self, t: Gc<Table>, k: i64, v: Value) {
        // Only called with live tables.
        let _ = self.heap.table_set_int(t, k, v);
    }

    /// Sets the global `name` to a Rust function.
    pub(crate) fn register(&mut self, name: &str, func: RustFn) {
        self.register_fast(name, func, crate::value::FastFn::None);
    }

    /// Like [`register`](Self::register), for a built-in that `OP_CALL` may
    /// run in place (`fast`, #149).
    pub(crate) fn register_fast(&mut self, name: &str, func: RustFn, fast: crate::value::FastFn) {
        let f = self.heap.alloc(RustFunction::new(func));
        self.mark_fast(Value::RustFunction(f), fast);
        let key = Value::String(self.heap.new_string(name.as_bytes()));
        // A string key and a live table: this cannot fail.
        let _ = self
            .heap
            .table_set(self.globals, key, Value::RustFunction(f));
    }

    /// Sets the limit of nested Rust calls ([`State::max_c_calls`]).
    pub(crate) fn set_max_c_calls(&mut self, limit: u32) {
        self.max_c_calls = limit;
        self.fast_fns.max_c_calls = limit;
    }

    /// Lets `OP_CALL` run the built-in `f` in place as `fast` (#149). An
    /// arena index past [`FAST_FN_SLOTS`] leaves `f` to the general call,
    /// which behaves the same.
    pub(crate) fn mark_fast(&mut self, f: Value, fast: crate::value::FastFn) {
        if let (Value::RustFunction(h), false) = (f, fast == crate::value::FastFn::None) {
            if let Some(slot) = self.fast_fns.slots.get_mut(h.index() as usize) {
                *slot = Some((h, fast));
            }
        }
    }

    /// The metamethod name of `event` (`G(L)->tmname[event]`).
    pub(crate) fn tm_name(&self, event: TagMethod) -> Gc<LuaString> {
        self.tm_names[event as usize]
    }

    // ------------------------------------------------------------------
    // Loading
    // ------------------------------------------------------------------

    /// Turns a compiled chunk into a closure whose first upvalue (`_ENV`)
    /// is the globals table (`lua_load` after `luaU_undump`/`luaY_parser`).
    /// The constants become values; equal string constants of the chunk
    /// are one string object (#55).
    ///
    /// The closure is not rooted: call or store it before the next safe
    /// point.
    pub(crate) fn load(&mut self, proto: Proto) -> Gc<LuaFunction> {
        self.load_with_env(proto, None)
    }

    /// [`load`](Self::load) with `env` as the first upvalue (`_ENV`)
    /// instead of the globals table, for chunks loaded with an environment.
    pub(crate) fn load_with_env(&mut self, proto: Proto, env: Option<Value>) -> Gc<LuaFunction> {
        let (p, data) = self.load_proto(proto, &mut BTreeMap::new());
        let env = env.unwrap_or(Value::Table(self.globals));
        // `luaF_initupvals`, then the first upvalue is the environment.
        let num_upvals = data.proto.upvalues.len();
        let upvals = match num_upvals {
            0 => crate::value::Upvals::Inline0,
            1 => crate::value::Upvals::Inline1([self.heap.alloc(Upvalue::Closed(env))]),
            2 => crate::value::Upvals::Inline2([
                self.heap.alloc(Upvalue::Closed(env)),
                self.heap.alloc(Upvalue::Closed(Value::Nil)),
            ]),
            n => {
                let mut v = Vec::with_capacity(n);
                v.push(self.heap.alloc(Upvalue::Closed(env)));
                for _ in 1..n {
                    v.push(self.heap.alloc(Upvalue::Closed(Value::Nil)));
                }
                crate::value::Upvals::Heap(v.into())
            }
        };
        self.heap.alloc(LuaFunction {
            proto: p,
            data,
            upvals,
        })
    }

    /// Loads a prototype and its nested prototypes into the heap. The
    /// recursion follows the nesting of functions, which the parser limits
    /// to 200 levels.
    ///
    /// `strings` maps the string constants loaded so far to their objects,
    /// so all equal constants of one chunk, in all its functions, are one
    /// string object, as the reference's lexer (`luaX_newstring`) and
    /// `lundump.c` share them. Short strings are interned anyway; this
    /// matters for long ones. The objects are not rooted: nothing may reach
    /// a safe point before the loaded closure exists.
    fn load_proto(
        &mut self,
        mut proto: Proto,
        strings: &mut BTreeMap<Rc<[u8]>, Gc<LuaString>>,
    ) -> (Gc<LuaProto>, Rc<ProtoData>) {
        let nested = core::mem::take(&mut proto.protos);
        let protos: Box<[Gc<LuaProto>]> = nested
            .into_iter()
            .map(|p| self.load_proto(p, strings).0)
            .collect();
        let klen = proto.constants.len();
        let mut constants = Vec::with_capacity(klen);
        let mut const_hashes = Vec::with_capacity(klen);
        for k in &proto.constants {
            match k {
                Constant::Nil => {
                    constants.push(Value::Nil);
                    const_hashes.push(None);
                }
                Constant::Bool(b) => {
                    constants.push(Value::Boolean(*b));
                    const_hashes.push(None);
                }
                Constant::Int(i) => {
                    constants.push(Value::Integer(*i));
                    const_hashes.push(None);
                }
                Constant::Float(f) => {
                    constants.push(Value::Float(*f));
                    const_hashes.push(None);
                }
                Constant::Str(s) => {
                    if s.len() <= crate::value::MAX_SHORT_LEN {
                        let (h, hash) = self.heap.new_short_string(s);
                        constants.push(Value::String(h));
                        const_hashes.push(Some((h, hash)));
                    } else {
                        let string = match strings.get(s) {
                            Some(&string) => string,
                            None => {
                                let string = self.heap.new_string(s);
                                strings.insert(s.clone(), string);
                                string
                            }
                        };
                        constants.push(Value::String(string));
                        const_hashes.push(None);
                    }
                }
            }
        }
        let data = Rc::new(ProtoData::new(
            proto,
            constants.into_boxed_slice(),
            const_hashes.into_boxed_slice(),
            protos,
        ));
        let p = self.heap.alloc(LuaProto { data: data.clone() });
        (p, data)
    }

    // ------------------------------------------------------------------
    // Entry point and protected calls
    // ------------------------------------------------------------------

    /// Calls `f` with `args` and returns all its results (`lua_pcall` with
    /// `LUA_MULTRET` from Rust). On an error the call frames and the stack
    /// are restored, so the state can be used again.
    ///
    /// The results are not rooted: store them before the next safe point.
    pub(crate) fn call_function(
        &mut self,
        f: Value,
        args: &[Value],
    ) -> Result<Vec<Value>, LuaError> {
        let func = self.thread.top;
        self.protected(|state| {
            state.check_stack(args.len() + 1)?;
            state.push(f)?;
            for &arg in args {
                state.push(arg)?;
            }
            state.call(func, -1)?;
            let results = state.thread.stack[func..state.thread.top].to_vec();
            state.thread.top = func;
            Ok(results)
        })
    }

    /// The error object of `e`, creating the message of an internal error.
    pub(crate) fn error_object(&mut self, e: &LuaError) -> Value {
        match e.status {
            Status::Internal => Value::String(self.heap.new_string(STALE_MESSAGE.as_bytes())),
            Status::Memory => Value::String(self.mem_err_msg),
            Status::Runtime | Status::ErrorHandling => self.error_value,
            Status::Yield | Status::CloseSelf => Value::Nil,
        }
    }

    /// The message of `e` as the standalone interpreter shows it
    /// (`msghandler` in `lua.c`, without the traceback): a string or number
    /// error object as text, else `(error object is a <type> value)`.
    pub(crate) fn error_message(&mut self, e: &LuaError) -> Vec<u8> {
        let v = self.error_object(e);
        self.error_value_text(v)
    }

    /// [`error_message`](Self::error_message) for an arbitrary error object
    /// (`v`), as the message handler of the standalone interpreter shows it.
    pub(crate) fn error_value_text(&mut self, v: Value) -> Vec<u8> {
        match v {
            Value::String(s) => match self.heap.get(s) {
                Ok(s) => s.as_bytes().to_vec(),
                Err(_) => STALE_MESSAGE.as_bytes().to_vec(),
            },
            _ => {
                if let Some(n) = as_number(v) {
                    let mut buf = Vec::new();
                    push_number(&mut buf, n);
                    return buf;
                }
                let mut msg = b"(error object is a ".to_vec();
                msg.extend_from_slice(&self.obj_type_name(v));
                msg.extend_from_slice(b" value)");
                msg
            }
        }
    }

    /// Calls `f` with `args` like [`call_function`](Self::call_function),
    /// but captures a traceback when the call fails, as the standalone
    /// interpreter does: an internal message handler turns the error object
    /// into its text followed by a `luaL_traceback` of the erroring frames
    /// (`msghandler` in `lua.c`). The returned error's object is therefore
    /// the message with the traceback; [`error_message`](Self::error_message)
    /// returns it.
    ///
    /// The results are not rooted: store them before the next safe point.
    pub(crate) fn call_function_traced(
        &mut self,
        f: Value,
        args: &[Value],
    ) -> Result<Vec<Value>, LuaError> {
        // `f` is not on a stack yet while the handler is allocated.
        let root = self.rust_roots.add(f);
        let base = self.thread.top;
        let result = self.protected(|state| {
            state.check_stack(args.len() + 3)?;
            let handler = state.heap.alloc(RustFunction::new(traceback_handler));
            // The handler at the level, the call above it.
            let handler_slot = state.thread.top;
            state.thread.stack[handler_slot] = Value::RustFunction(handler);
            state.thread.top = handler_slot + 1;
            let func = state.thread.top;
            state.push(f)?;
            for &arg in args {
                state.push(arg)?;
            }
            state.pcall_raw(func, handler_slot, |state| state.call(func, -1))?;
            let results = state.thread.stack[func..state.thread.top].to_vec();
            state.thread.top = base;
            Ok(results)
        });
        self.rust_roots.remove(root);
        result
    }

    // ------------------------------------------------------------------
    // Helpers for Rust functions
    // ------------------------------------------------------------------

    /// The running frame.
    #[inline]
    pub(crate) fn ci(&self) -> &CallInfo {
        // There is always the base frame.
        &self.thread.frames[self.thread.frames.len() - 1]
    }

    /// The number of arguments of the running Rust function
    /// (`lua_gettop`).
    #[inline]
    pub(crate) fn arg_count(&self) -> usize {
        self.thread.top - (self.ci().func + 1)
    }

    /// Argument `i` (from 1) of the running Rust function, `nil` if absent.
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn arg(&self, i: usize) -> Value {
        let idx = self.ci().func + i;
        if i >= 1 && idx < self.thread.top {
            self.thread.stack.get(idx).copied().unwrap_or(Value::Nil)
        } else {
            Value::Nil
        }
    }

    /// The number of upvalues of the running Rust function (0 if the
    /// running value is not one).
    #[inline]
    pub(crate) fn rust_upvalue_count(&self) -> usize {
        match self.thread.stack[self.ci().func] {
            Value::RustFunction(f) => self.heap.get(f).map(|f| f.upvalues.len()).unwrap_or(0),
            _ => 0,
        }
    }

    /// Upvalue `i` (from 0) of the running Rust function.
    #[inline]
    pub(crate) fn rust_upvalue(&self, i: usize) -> Result<Value, LuaError> {
        match self.thread.stack[self.ci().func] {
            Value::RustFunction(f) => Ok(self
                .heap
                .get(f)?
                .upvalues
                .get(i)
                .copied()
                .unwrap_or(Value::Nil)),
            _ => Ok(Value::Nil),
        }
    }

    // ------------------------------------------------------------------
    // Helpers for the interpreter
    // ------------------------------------------------------------------

    /// The value of an upvalue.
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn upval_get(&self, uv: Gc<Upvalue>) -> Result<Value, StaleHandle> {
        Ok(match *self.heap.get(uv)? {
            Upvalue::Closed(v) => v,
            Upvalue::Open { thread, index } => {
                if thread == self.thread_ref {
                    self.thread.stack[index]
                } else {
                    self.heap.get(thread)?.stack[index]
                }
            }
        })
    }

    /// Assigns to an upvalue.
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn upval_set(&mut self, uv: Gc<Upvalue>, v: Value) -> Result<(), StaleHandle> {
        if let Some((thread, index)) = self.heap.upvalue_set(uv, v)? {
            // An open upvalue: a stack slot, which needs no barrier.
            if thread == self.thread_ref {
                self.thread.stack[index] = v;
            } else {
                self.heap.get_mut(thread)?.stack[index] = v;
            }
        }
        Ok(())
    }

    /// `t[key] = v` without metamethods, with the reference errors for
    /// `nil` and NaN keys (`luaH_set` via `luaH_newkey`).
    #[inline]
    pub(crate) fn table_set(&mut self, t: Gc<Table>, key: Value, v: Value) -> Result<(), LuaError> {
        self.table_set_with_hash(t, key, None, v)
    }

    /// [`table_set`](Self::table_set) with a precomputed short-string `hash`
    /// when `key` is a short string constant.
    #[inline]
    pub(crate) fn table_set_with_hash(
        &mut self,
        t: Gc<Table>,
        key: Value,
        hash: Option<u32>,
        v: Value,
    ) -> Result<(), LuaError> {
        match self.heap.table_set_with_hash(t, key, hash, v) {
            Ok(()) => Ok(()),
            Err(TableError::NoMemory) => self.table_set_retry(t, key, hash, v),
            Err(TableError::Stale) => Err(LuaError::stale()),
            Err(e) => Err(self.runerror(e.message())),
        }
    }

    #[cold]
    fn table_set_retry(
        &mut self,
        t: Gc<Table>,
        key: Value,
        hash: Option<u32>,
        v: Value,
    ) -> Result<(), LuaError> {
        let r_t = self.rust_roots.add(Value::Table(t));
        let r_k = key.gc_ref().map(|_| self.rust_roots.add(key));
        let r_v = v.gc_ref().map(|_| self.rust_roots.add(v));
        self.emergency_gc();
        if let Some(r) = r_v {
            self.rust_roots.remove(r);
        }
        if let Some(r) = r_k {
            self.rust_roots.remove(r);
        }
        self.rust_roots.remove(r_t);
        match self.heap.table_set_with_hash(t, key, hash, v) {
            Ok(()) => Ok(()),
            Err(TableError::NoMemory) => Err(self.memory_error()),
            Err(TableError::Stale) => Err(LuaError::stale()),
            Err(e) => Err(self.runerror(e.message())),
        }
    }

    /// `t[k] = v` for an integer key without metamethods, running an
    /// emergency collection and retrying if the resize hits the memory limit.
    #[inline]
    pub(crate) fn table_set_int(&mut self, t: Gc<Table>, k: i64, v: Value) -> Result<(), LuaError> {
        match self.heap.table_set_int(t, k, v) {
            Ok(()) => Ok(()),
            Err(TableError::NoMemory) => self.table_set_int_retry(t, k, v),
            Err(TableError::Stale) => Err(LuaError::stale()),
            Err(e) => Err(self.runerror(e.message())),
        }
    }

    #[cold]
    fn table_set_int_retry(&mut self, t: Gc<Table>, k: i64, v: Value) -> Result<(), LuaError> {
        let r_t = self.rust_roots.add(Value::Table(t));
        let r_v = v.gc_ref().map(|_| self.rust_roots.add(v));
        self.emergency_gc();
        if let Some(r) = r_v {
            self.rust_roots.remove(r);
        }
        self.rust_roots.remove(r_t);
        match self.heap.table_set_int(t, k, v) {
            Ok(()) => Ok(()),
            Err(TableError::NoMemory) => Err(self.memory_error()),
            Err(TableError::Stale) => Err(LuaError::stale()),
            Err(e) => Err(self.runerror(e.message())),
        }
    }
}

/// The message handler of [`State::call_function_traced`] and of the
/// standalone interpreter's `docall`: the error object's text followed by
/// the traceback of the erroring frames, as `msghandler` in `lua.c` builds
/// it (`luaL_traceback` from level 1, the caller of the handler). An error
/// object that is not a string or number and whose `__tostring` returns a
/// string is that string, without a traceback.
pub(crate) fn traceback_handler(state: &mut State) -> Result<usize, LuaError> {
    let obj = state.arg(1);
    if !matches!(obj, Value::String(_) | Value::Integer(_) | Value::Float(_)) {
        if let Some(metamethod) = state.get_metafield(obj, "__tostring")? {
            let top = state.thread.top;
            state.check_stack(2)?;
            state.thread.stack[top] = metamethod;
            state.thread.stack[top + 1] = obj;
            state.thread.top = top + 2;
            state.call_noyield(top, 1)?;
            let result = state.thread.stack[top];
            state.thread.top = top;
            // `lua_type(L, -1) == LUA_TSTRING`: a number is not accepted.
            if matches!(result, Value::String(_)) {
                state.push(result)?;
                return Ok(1);
            }
        }
    }
    let msg = state.error_value_text(obj);
    let traceback = state.traceback(Some(&msg), 1)?;
    let s = state.heap.new_string(&traceback);
    state.push(Value::String(s))?;
    Ok(1)
}

/// The name of a metamethod event (`luaT_eventname`).
pub(crate) fn tm_name(tm: TagMethod) -> &'static str {
    match tm {
        TagMethod::Index => "__index",
        TagMethod::NewIndex => "__newindex",
        TagMethod::Gc => "__gc",
        TagMethod::Mode => "__mode",
        TagMethod::Len => "__len",
        TagMethod::Eq => "__eq",
        TagMethod::Add => "__add",
        TagMethod::Sub => "__sub",
        TagMethod::Mul => "__mul",
        TagMethod::Mod => "__mod",
        TagMethod::Pow => "__pow",
        TagMethod::Div => "__div",
        TagMethod::IDiv => "__idiv",
        TagMethod::BAnd => "__band",
        TagMethod::BOr => "__bor",
        TagMethod::BXor => "__bxor",
        TagMethod::Shl => "__shl",
        TagMethod::Shr => "__shr",
        TagMethod::Unm => "__unm",
        TagMethod::BNot => "__bnot",
        TagMethod::Lt => "__lt",
        TagMethod::Le => "__le",
        TagMethod::Concat => "__concat",
        TagMethod::Call => "__call",
        TagMethod::Close => "__close",
    }
}
