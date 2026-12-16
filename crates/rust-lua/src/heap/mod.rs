//! The garbage-collected heap.
//!
//! Every collectable object (strings, tables, functions, userdata, threads)
//! lives in the [`Heap`], in one typed [`Arena`] per object kind. Lua code and
//! Rust code refer to objects through [`Gc`] handles: a slot index and a
//! generation. A handle to a freed object is stale: every accessor returns
//! [`StaleHandle`] for it, never another object and never a panic. There is no
//! `unsafe` code; memory safety does not depend on the collector being right.
//!
//! # Collector design and extension points
//!
//! The collector (`gc/`, a port of `lgc.c`) is an incremental mark &
//! sweep with the reference's generational mode, organised by the
//! reference's phases ([`GcState`]) so each part of #14 has its own file:
//!
//! - `gc/mod.rs`: the driver. [`Heap::full_gc`] runs a cycle through every
//!   phase; `Heap::atomic` calls the hooks below in the reference order.
//!   The collector's data (phase, two whites, gray worklists, debt, the GC
//!   parameters, weak and finalizer lists, the interned names `__mode` and
//!   `__gc`) is `Heap::gc`.
//! - `gc/weak.rs`: [`TableMode`], table traversal and the
//!   `converge_ephemerons` / `clear_by_keys` / `clear_by_values` hooks
//!   (weak tables and ephemerons, #41).
//! - `gc/finalize.rs`: `check_finalizer`, `separate_to_be_finalized`,
//!   `mark_being_finalized` and the finalizer lists (`__gc`, #42).
//! - `gc/incremental.rs`: `step` / `single_step`, debt pacing and the
//!   write barriers `barrier` / `barrier_back` (incremental collection,
//!   #43).
//! - `gc/generational.rs`: [`GcKind`], minor collections and the switches
//!   between minor, major and incremental collection (#44). Every arena
//!   slot carries an [`Age`] for it next to its colour.
//!
//! Each hook's rustdoc states which phase calls it and what it receives.
//! Two mechanisms carry everything:
//!
//! - **Colours.** Every arena slot has a [`Color`](arena::Color) (`u8`):
//!   one of two whites (not reached yet), gray (reached, its references
//!   not traced yet) and black (reached and traced). Objects are allocated
//!   in the current white and `atomic` flips it, so an object a cycle did
//!   not reach stays in the other white and is dead; the sweep frees it
//!   and turns the survivors white again.
//! - **Gray worklist.** Marking an object means pushing its [`GcRef`] onto a
//!   [`Tracer`]; the collector colours new white entries gray and drops
//!   the others. It pops a gray object, colours it black and calls its
//!   [`Trace::trace`], which pushes the objects it refers to. Because the
//!   worklist is an explicit `Vec`, deep structures (long linked lists of
//!   tables) cannot overflow the Rust stack. Every object kind implements
//!   [`Trace`]; when an object type gets fields that hold values or handles,
//!   its `trace` must mark them.
//!
//! **Stores and barriers.** Every store of a value into a heap object goes
//! through a `Heap` method that calls a write barrier: [`Heap::table_set`],
//! [`Heap::table_set_int`], [`Heap::set_metatable`],
//! [`Heap::set_user_value`], [`Heap::upvalue_set`] and
//! [`Heap::close_upvalue`]. [`Heap::get_mut`] only hands out kinds that
//! need no barrier ([`NoBarrier`]), so new code cannot store around one.
//! The barriers run in `gc/incremental.rs`; new stores must go through a
//! barrier-aware method. `Heap::new_string` never hands out a dead short
//! string: the atomic phase removes the unmarked ones from the intern
//! table before the white flips, so the resurrection of `internshrstr`
//! is not needed.
//!
//! # Memory accounting
//!
//! The heap keeps an estimate of its size in bytes ([`Heap::total_bytes`]):
//! each object's slot plus the buffers it owns, counted when the object is
//! allocated or freed, when a table grows or shrinks, and, at the safe
//! points, for the running thread's buffers ([`Heap::sync_running_thread`]).
//! Each change also moves the collection debt
//! ([`Heap::account_alloc`] / [`Heap::account_free`]);
//! [`Heap::should_collect`] is true when the debt is not positive. The VM
//! calls it at safe points.

mod arena;
mod gc;
mod strings;

// `arena::Color` is only used inside `heap` (the collector).
pub(crate) use arena::{Age, Arena, Color, Gc, StaleHandle, SweepStep};
pub(crate) use gc::Roots;
// For #41 (weak tables), #43 (`collectgarbage("step")`) and the tests.
#[allow(unused_imports)]
pub(crate) use gc::{GcKind, GcState, TableMode};

use alloc::vec::Vec;

use crate::number::{Number, num_eq};
#[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
use crate::table::ArrayViewMut;
use crate::table::{Table, TableError, TablePool};
use crate::value::{
    LuaFunction, LuaProto, LuaString, MAX_SHORT_LEN, Payload, RustFunction, StringKind, Thread,
    Upvalue, Userdata, Value, hash_bytes,
};
use crate::vm::stack::EXTRA_STACK;
use strings::StringTable;

/// An untyped handle to any heap object: what the gray worklist holds.
#[repr(u64)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum GcRef {
    String(Gc<LuaString>),
    Table(Gc<Table>),
    LuaFunction(Gc<LuaFunction>),
    RustFunction(Gc<RustFunction>),
    Userdata(Gc<Userdata>),
    Thread(Gc<Thread>),
    Proto(Gc<LuaProto>),
    Upvalue(Gc<Upvalue>),
}

/// An object that can refer to other heap objects.
pub(crate) trait Trace {
    /// Marks every heap object this object refers to, with
    /// [`Tracer::mark`] or [`Tracer::mark_value`].
    fn trace(&self, tracer: &mut Tracer);
}

/// The gray worklist of a collection: objects that have been reached but
/// whose references have not been traced yet.
#[derive(Debug, Default)]
pub(crate) struct Tracer {
    gray: Vec<GcRef>,
}

impl Tracer {
    /// An empty worklist.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Marks the object `h` names: pushes it onto the worklist.
    pub(crate) fn mark<T: HeapObject>(&mut self, h: Gc<T>) {
        self.gray.push(T::gc_ref(h));
    }

    /// Marks the object `r` names.
    // For #14 (weak tables, finalizers).
    #[allow(dead_code)]
    pub(crate) fn mark_ref(&mut self, r: GcRef) {
        self.gray.push(r);
    }

    /// Marks the object `value` refers to, if it is a heap value.
    pub(crate) fn mark_value(&mut self, value: Value) {
        if let Some(r) = value.gc_ref() {
            self.gray.push(r);
        }
    }

    /// Takes the next object to trace off the worklist.
    pub(crate) fn pop(&mut self) -> Option<GcRef> {
        self.gray.pop()
    }

    /// Whether the worklist is empty.
    // Used by tests; the incremental collector (#14) needs it.
    #[allow(dead_code)]
    pub(crate) fn is_empty(&self) -> bool {
        self.gray.is_empty()
    }
}

/// An object kind that lives in the [`Heap`].
pub(crate) trait HeapObject: Trace + Sized {
    /// The heap's arena for this kind.
    fn arena(heap: &Heap) -> &Arena<Self>;

    /// The heap's arena for this kind, mutably.
    fn arena_mut(heap: &mut Heap) -> &mut Arena<Self>;

    /// The untyped handle.
    fn gc_ref(h: Gc<Self>) -> GcRef;

    /// Bytes the object owns outside its arena slot (buffers).
    fn extra_bytes(&self) -> usize {
        0
    }

    /// The estimated size of the object `h` names, or 0 for a stale handle
    /// (the collector counts the bytes it marks and frees).
    fn bytes_of(heap: &Heap, h: Gc<Self>) -> usize {
        heap.get(h).map_or(0, object_bytes)
    }
}

macro_rules! heap_object {
    ($ty:ty, $field:ident, $variant:ident $(, |$this:ident| $extra:expr)?) => {
        impl HeapObject for $ty {
            #[inline]
            fn arena(heap: &Heap) -> &Arena<Self> {
                &heap.$field
            }

            #[inline]
            fn arena_mut(heap: &mut Heap) -> &mut Arena<Self> {
                &mut heap.$field
            }

            #[inline]
            fn gc_ref(h: Gc<Self>) -> GcRef {
                GcRef::$variant(h)
            }

            $(
                #[inline]
                fn extra_bytes(&self) -> usize {
                    let $this = self;
                    $extra
                }
            )?
        }
    };
}

heap_object!(LuaString, strings, String, |s| s.as_bytes().len());
heap_object!(Table, tables, Table, |t| t.heap_bytes());
heap_object!(LuaFunction, lua_functions, LuaFunction, |f| f
    .upvals
    .heap_bytes());
heap_object!(RustFunction, rust_functions, RustFunction, |f| f
    .upvalues
    .heap_bytes());
heap_object!(Userdata, userdata, Userdata, |u| u.heap_bytes());
heap_object!(Thread, threads, Thread, |t| if t.extra_bytes != 0 {
    t.extra_bytes
} else {
    t.stack.capacity() * size_of::<Value>()
        + t.frames.capacity() * size_of::<crate::value::CallInfo>()
        + t.open_upvals.capacity() * size_of::<(usize, Gc<Upvalue>)>()
        + t.tbc.capacity() * size_of::<usize>()
});
// A prototype's data is shared with its closures through an `Rc`; it is
// counted once, here.
heap_object!(LuaProto, protos, Proto, |p| p.data.heap_bytes());
heap_object!(Upvalue, upvalues, Upvalue);

/// An object kind whose fields can be changed through [`Heap::get_mut`]
/// without a write barrier. Only threads: the atomic phase traverses every
/// reached thread again, as the reference does (threads are never black
/// between steps). Tables, upvalues, userdata, functions and prototypes
/// are changed only through barrier-aware `Heap` methods.
pub(crate) trait NoBarrier: HeapObject {}

impl NoBarrier for Thread {}

/// The estimated size of `obj` in the heap.
fn object_bytes<T: HeapObject>(obj: &T) -> usize {
    size_of::<T>() + obj.extra_bytes()
}

/// Options for a new [`Heap`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct HeapConfig {
    /// The seed for string hashing. `None` picks a random seed with the `std`
    /// feature and a fixed one without it.
    pub(crate) seed: Option<u64>,
}

/// The string hash seed without `std`, which has no source of randomness.
#[cfg(not(feature = "std"))]
const FIXED_SEED: u64 = 0x9e37_79b9_7f4a_7c15;

/// A random seed for string hashing (`luai_makeseed`), from the standard
/// library's randomly keyed hasher.
#[cfg(feature = "std")]
fn default_seed() -> u64 {
    use std::hash::BuildHasher;
    std::collections::hash_map::RandomState::new().hash_one(crate::LUA_VERSION)
}

#[cfg(not(feature = "std"))]
fn default_seed() -> u64 {
    FIXED_SEED
}

/// Pool of recycled [`Thread`] objects so short-lived coroutines reuse their
/// boxed body, stack, and call-frame vectors without `malloc`/`free` churn.
#[derive(Debug, Default)]
struct ThreadPool {
    threads: Vec<Thread>,
}

impl ThreadPool {
    const MAX_POOLED: usize = 16;

    #[inline]
    fn recycle(&mut self, mut thread: Thread) {
        if self.threads.len() < Self::MAX_POOLED
            && !thread.stack.is_empty()
            && thread.stack.capacity() <= 512
            && thread.frames.capacity() <= 64
        {
            thread.stack.clear();
            thread.frames.clear();
            thread.open_upvals.clear();
            thread.tbc.clear();
            thread.continuations.clear();
            thread.top = 0;
            thread.n_ccalls = 0;
            thread.nny = 0;
            thread.errfunc = 0;
            thread.status = crate::value::ThreadStatus::Ok;
            thread.hooks = crate::value::HookState::default();
            thread.ran_since_gc = false;
            #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
            {
                thread.parked = None;
            }
            self.threads.push(thread);
        }
    }

    #[inline]
    fn alloc_thread(&mut self, f: Value, hooks: crate::value::HookState) -> Thread {
        if let Some(mut thread) = self.threads.pop() {
            thread.stack.resize(
                crate::vm::BASIC_STACK_SIZE + crate::vm::stack::EXTRA_STACK,
                Value::Nil,
            );
            thread.stack[1] = f;
            thread.top = 2;
            thread.frames.push(crate::value::CallInfo::base());
            thread.hooks = hooks;
            thread.refresh_extra_bytes();
            thread
        } else {
            let mut thread = Thread::with_base_frame();
            thread.stack[1] = f;
            thread.top = 2;
            thread.hooks = hooks;
            thread
        }
    }

    fn clear(&mut self) {
        self.threads.clear();
    }
}

/// Result of [`Heap::switch_thread_flat_resume`] (#162).
#[cfg(all(
    not(debug_assertions),
    not(feature = "opcode-stats"),
    feature = "lib-coroutine"
))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FlatResumeStart {
    /// Target yielded with a valid parked frame; threads are swapped,
    /// `f` holds the coroutine's frame, and arguments are in place.
    Yielded,
    /// Target was not yet started and has a Lua function body; threads are
    /// swapped and frame 1 is pushed.
    Fresh,
    /// Target does not qualify for the flat path; nothing changed.
    Fallback,
}

/// Result of [`Heap::switch_thread_flat_return`] (#162).
#[cfg(all(
    not(debug_assertions),
    not(feature = "opcode-stats"),
    feature = "lib-coroutine"
))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FlatReturnOutcome {
    /// Results delivered directly to the resumer's call slot; threads swapped
    /// and `f` holds the resumer's parked frame.
    Done,
    /// Results delivered directly to the resumer's call slot; threads swapped
    /// and the caller must reload the resumer's frame.
    DoneReload,
    /// Resumer has hooks enabled; raw results are on top of the resumer's
    /// stack and the caller must finish through `poscall`.
    NeedPoscall,
    /// Resumer's stack lacked room (`"too many results to resume"`); threads
    /// swapped with no results moved.
    Overflow,
}

/// Cold helper for [`Heap::switch_thread_flat_resume`] when `wanted` and `narg`
/// are not one of the common fixed-count pairs.
#[cfg(all(
    not(debug_assertions),
    not(feature = "opcode-stats"),
    feature = "lib-coroutine"
))]
#[cold]
#[inline(never)]
fn copy_flat_resume_args(
    slot_to: &mut Thread,
    running: &Thread,
    dst: usize,
    first: usize,
    narg: usize,
    wanted: i32,
) -> bool {
    let w = if wanted < 0 { narg } else { wanted as usize };
    if slot_to.stack.len() <= dst + w + EXTRA_STACK {
        return false;
    }
    let copy = narg.min(w);
    if copy == 1 {
        slot_to.stack[dst] = running.stack[first];
    } else if copy > 1 {
        slot_to.stack[dst..dst + copy].copy_from_slice(&running.stack[first..first + copy]);
    }
    if copy < w {
        slot_to.stack[dst + copy..dst + w].fill(Value::Nil);
    }
    slot_to.top = dst + w;
    true
}

/// The garbage-collected heap: one arena per object kind.
#[derive(Debug)]
pub(crate) struct Heap {
    strings: Arena<LuaString>,
    tables: Arena<Table>,
    lua_functions: Arena<LuaFunction>,
    rust_functions: Arena<RustFunction>,
    userdata: Arena<Userdata>,
    threads: Arena<Thread>,
    protos: Arena<LuaProto>,
    upvalues: Arena<Upvalue>,
    /// The interned short strings.
    interned: StringTable,
    /// Recycled small table buffers to avoid `malloc`/`free` churn.
    table_pool: TablePool,
    /// Recycled short-lived coroutine threads.
    thread_pool: ThreadPool,
    // Read by `seed`, which the tests and `math.random` (#12) use.
    #[allow(dead_code)]
    seed: u64,
    /// `seed` folded to the 32 bits of the string hash.
    string_seed: u32,
    /// Incremented by [`Self::join_upvalue`] so `State::execute` can
    /// invalidate cached closure upvalues after `debug.upvaluejoin`.
    pub(crate) upval_epoch: u32,
    total_bytes: usize,
    /// Optional soft limit on [`total_bytes`](Self::total_bytes) configured
    /// by `LuaBuilder::memory_limit`. `None` disables the limit.
    memory_limit: Option<usize>,
    /// The bytes of the running thread's buffers that [`total_bytes`]
    /// already counts. The running thread lives outside the heap while it
    /// runs, so its stack grows without an allocation the heap can see.
    running_thread_bytes: usize,
    /// The collector's phase, worklist, lists and pacing (`gc/mod.rs`).
    gc: gc::GcData,
    /// Test-only switch that turns the `jit` hot-loop tier off, so the
    /// differential tests of #126 can run one program with and without it.
    #[cfg(all(test, feature = "jit", not(feature = "opcode-stats")))]
    pub(crate) hotloops_off: bool,
    /// Handle identity of the base library's `next` function (set by
    /// `baselib::open`), used by `vm/hotloop/generic.rs` to guard `pairs`/`next`.
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    base_next: Option<Gc<RustFunction>>,
    /// Handle identity of the base library's `ipairs` iterator (`ipairs_aux`,
    /// set by `baselib::open`), used by `vm/hotloop/generic.rs` to guard `ipairs`.
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    base_ipairs_aux: Option<Gc<RustFunction>>,
}

impl Default for Heap {
    fn default() -> Self {
        Self::new(HeapConfig::default())
    }
}

impl Heap {
    /// An empty heap.
    pub(crate) fn new(config: HeapConfig) -> Self {
        let seed = config.seed.unwrap_or_else(default_seed);
        let mut heap = Heap {
            strings: Arena::new(),
            tables: Arena::new(),
            lua_functions: Arena::new(),
            rust_functions: Arena::new(),
            userdata: Arena::new(),
            threads: Arena::new(),
            protos: Arena::new(),
            upvalues: Arena::new(),
            interned: StringTable::default(),
            table_pool: TablePool::default(),
            thread_pool: ThreadPool::default(),
            seed,
            string_seed: (seed ^ (seed >> 32)) as u32,
            upval_epoch: 0,
            total_bytes: 0,
            memory_limit: None,
            running_thread_bytes: 0,
            #[cfg(all(test, feature = "jit", not(feature = "opcode-stats")))]
            hotloops_off: false,
            #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
            base_next: None,
            #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
            base_ipairs_aux: None,
            gc: gc::GcData {
                params: gc::default_params(),
                ..gc::GcData::default()
            },
        };
        // The names the collector looks up in metatables, so `heap/` needs
        // nothing from `vm/`. Fixed (`luaC_fix`) so collections never mark or
        // sweep them.
        let mode_name = heap.new_string(b"__mode");
        heap.fix_string(mode_name);
        heap.gc.mode_name = Some(mode_name);
        let gc_name = heap.new_string(b"__gc");
        heap.fix_string(gc_name);
        heap.gc.gc_name = Some(gc_name);
        heap
    }

    /// The seed for string hashing.
    // Used by tests and by `math.random` (#12).
    #[allow(dead_code)]
    pub(crate) fn seed(&self) -> u64 {
        self.seed
    }

    /// The number of slots, live or free, of arena `index`, in the sweep
    /// order of `gc/incremental.rs`.
    pub(crate) fn arena_len(&self, index: usize) -> usize {
        match index {
            0 => self.strings.slots_len(),
            1 => self.tables.slots_len(),
            2 => self.lua_functions.slots_len(),
            3 => self.rust_functions.slots_len(),
            4 => self.userdata.slots_len(),
            5 => self.threads.slots_len(),
            6 => self.protos.slots_len(),
            7 => self.upvalues.slots_len(),
            _ => 0,
        }
    }

    /// The estimated number of bytes the heap's objects use.
    // Used by tests and by `collectgarbage("count")` (#43).
    #[allow(dead_code)]
    pub(crate) fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// The estimated bytes currently in use, including any unsynced growth
    /// of the running `thread`'s buffers.
    #[inline]
    pub(crate) fn used_bytes(&self, running: &Thread) -> usize {
        self.total_bytes
            .saturating_sub(self.running_thread_bytes)
            .saturating_add(running.extra_bytes())
    }

    /// The configured soft memory limit in bytes, if any.
    #[inline(always)]
    pub(crate) fn memory_limit(&self) -> Option<usize> {
        self.memory_limit
    }

    /// Sets or clears the soft memory limit in bytes.
    pub(crate) fn set_memory_limit(&mut self, limit: Option<usize>) {
        self.memory_limit = limit;
    }

    /// Remaining byte budget before reaching [`memory_limit`](Self::memory_limit),
    /// or `None` when no limit is configured.
    #[inline(always)]
    pub(crate) fn remaining_budget(&self) -> Option<usize> {
        self.memory_limit
            .map(|limit| limit.saturating_sub(self.total_bytes))
    }

    /// Whether `extra` more bytes fit under the memory limit as it stands,
    /// without a collection; always `true` without a limit.
    ///
    /// Fast paths that allocate or grow speculatively ask this first and
    /// fall back to their slow path when it is `false`, so they never raise
    /// `not enough memory` or run an emergency collection themselves (#111).
    /// It counts [`total_bytes`](Self::total_bytes), which includes the
    /// running thread's stack as of the last
    /// [`sync_running_thread`](Self::sync_running_thread).
    #[cfg(not(feature = "opcode-stats"))]
    #[inline(always)]
    pub(crate) fn has_headroom(&self, extra: usize) -> bool {
        match self.memory_limit {
            None => true,
            Some(limit) => self.total_bytes.saturating_add(extra) <= limit,
        }
    }

    /// Counts `bytes` more allocated bytes: the next collection becomes due
    /// sooner (`luaM_realloc_`, which lowers `GCdebt`).
    pub(crate) fn account_alloc(&mut self, bytes: usize) {
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.gc.debt = self.gc.debt.saturating_sub(bytes as i64);
    }

    /// Counts `bytes` fewer allocated bytes (`luaM_realloc_`, which raises
    /// `GCdebt`).
    pub(crate) fn account_free(&mut self, bytes: usize) {
        self.total_bytes = self.total_bytes.saturating_sub(bytes);
        self.gc.debt = self.gc.debt.saturating_add(bytes as i64);
    }

    /// Counts the buffers of the running thread, which lives outside the
    /// heap while it runs and can grow without an allocation the heap sees
    /// (`luaE_threadsize` of a live thread). Called at the safe points
    /// (before a collection reads the size, and after the stack shrinks).
    pub(crate) fn sync_running_thread(&mut self, thread: &Thread) {
        let bytes = thread.extra_bytes();
        if bytes >= self.running_thread_bytes {
            self.account_alloc(bytes - self.running_thread_bytes);
        } else {
            self.account_free(self.running_thread_bytes - bytes);
        }
        self.running_thread_bytes = bytes;
    }

    /// Swaps the running thread `running` (whose empty heap slot is `from`)
    /// with the non-running thread in heap slot `to`, updating the heap's
    /// byte accounting in place without constructing or dropping a
    /// [`Thread`].
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn switch_thread(
        &mut self,
        from: Gc<Thread>,
        to: Gc<Thread>,
        running: &mut Thread,
    ) -> Result<(), StaleHandle> {
        if from == to {
            if !self.threads.contains(from) {
                return Err(StaleHandle);
            }
            return Ok(());
        }
        let (slot_from, slot_to) = self.threads.get2_mut(from, to)?;
        let out_bytes = running.extra_bytes;
        let prev_bytes = self.running_thread_bytes;
        core::mem::swap(slot_from, running);
        slot_from.ran_since_gc = true;
        core::mem::swap(slot_to, running);
        let in_bytes = running.extra_bytes;
        self.running_thread_bytes = in_bytes;
        if out_bytes != prev_bytes {
            if out_bytes > prev_bytes {
                self.account_alloc(out_bytes - prev_bytes);
            } else {
                self.account_free(prev_bytes - out_bytes);
            }
        }
        Ok(())
    }

    /// Validates `to`'s coroutine status and stack room, then swaps `running`
    /// (whose slot is `from`) with `to` and moves `narg` arguments starting at
    /// `first` into `to` in a single arena lookup. Returns `Ok(None)` on
    /// success, or `Ok(Some(err_msg))` if `to` cannot be resumed.
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn switch_thread_and_move_args(
        &mut self,
        from: Gc<Thread>,
        to: Gc<Thread>,
        running: &mut Thread,
        first: usize,
        narg: usize,
        max_stack: usize,
    ) -> Result<Option<&'static str>, StaleHandle> {
        let (slot_from, slot_to) = self.threads.get2_mut(from, to)?;
        if slot_to.top + EXTRA_STACK + narg > max_stack {
            return Ok(Some("too many arguments to resume"));
        }
        match slot_to.status {
            crate::value::ThreadStatus::Yield => {}
            crate::value::ThreadStatus::Ok if slot_to.frames.len() > 1 => {
                return Ok(Some("cannot resume non-suspended coroutine"));
            }
            crate::value::ThreadStatus::Ok if slot_to.top == 1 => {
                return Ok(Some("cannot resume dead coroutine"));
            }
            crate::value::ThreadStatus::Ok => {}
            crate::value::ThreadStatus::Error(_) => {
                return Ok(Some("cannot resume dead coroutine"));
            }
        }
        let out_bytes = running.extra_bytes;
        let prev_bytes = self.running_thread_bytes;
        core::mem::swap(slot_from, running);
        slot_from.ran_since_gc = true;
        core::mem::swap(slot_to, running);
        let in_bytes = running.extra_bytes;
        self.running_thread_bytes = in_bytes;

        // Room for the arguments and the extra slots (`luaD_checkstack`).
        let top = running.top;
        if running.stack.len() <= top + narg + EXTRA_STACK {
            let new_len = (top + narg + EXTRA_STACK + 8).min(max_stack + EXTRA_STACK);
            running.stack.resize(new_len, Value::Nil);
            running.refresh_extra_bytes();
        }
        if narg == 1 {
            running.stack[top] = slot_from.stack[first];
        } else if narg > 1 {
            running.stack[top..top + narg].copy_from_slice(&slot_from.stack[first..first + narg]);
        }
        slot_from.top = first;
        running.top = top + narg;

        if out_bytes != prev_bytes {
            if out_bytes > prev_bytes {
                self.account_alloc(out_bytes - prev_bytes);
            } else {
                self.account_free(prev_bytes - out_bytes);
            }
        }
        Ok(None)
    }

    /// Checks stack room on `to`, swaps `running` (whose slot is `from`) with
    /// `to`, and moves `nres` results into `to` in a single arena lookup.
    /// Returns `Ok(true)` if results moved, or `Ok(false)` if `to` lacks stack
    /// room (in which case the switch still completed with 0 results moved).
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn switch_thread_and_move_results(
        &mut self,
        from: Gc<Thread>,
        to: Gc<Thread>,
        running: &mut Thread,
        nres: usize,
        keep: usize,
        max_stack: usize,
    ) -> Result<bool, StaleHandle> {
        let (slot_from, slot_to) = self.threads.get2_mut(from, to)?;
        let co_top = running.top;
        running.top = co_top - nres + keep;
        let prev_top = slot_to.top;
        let overflow = prev_top + EXTRA_STACK + nres + 1 > max_stack;
        let mut grown = 0;
        if !overflow {
            if slot_to.stack.len() <= prev_top + nres + 1 + EXTRA_STACK {
                let old_bytes = slot_to.extra_bytes;
                let new_len = (prev_top + nres + 1 + EXTRA_STACK + 8).min(max_stack + EXTRA_STACK);
                slot_to.stack.resize(new_len, Value::Nil);
                slot_to.refresh_extra_bytes();
                grown = slot_to.extra_bytes - old_bytes;
            }
            if nres == 1 {
                slot_to.stack[prev_top] = running.stack[co_top - 1];
            } else if nres > 1 {
                slot_to.stack[prev_top..prev_top + nres]
                    .copy_from_slice(&running.stack[co_top - nres..co_top]);
            }
            slot_to.top = prev_top + nres;
        }

        let out_bytes = running.extra_bytes;
        let prev_bytes = self.running_thread_bytes;
        core::mem::swap(slot_from, running);
        slot_from.ran_since_gc = true;
        core::mem::swap(slot_to, running);
        let in_bytes = running.extra_bytes;
        self.running_thread_bytes = in_bytes;

        if out_bytes != prev_bytes {
            if out_bytes > prev_bytes {
                self.account_alloc(out_bytes - prev_bytes);
            } else {
                self.account_free(prev_bytes - out_bytes);
            }
        }
        if grown != 0 {
            self.account_alloc(grown);
        }
        Ok(!overflow)
    }

    /// Hot path for resuming a flat-entered coroutine (#162): swaps `running`
    /// (`from`) with `to`, moves `narg` arguments directly into `to`'s yield
    /// result slots, and swaps `f` with `to.parked` (parking the resumer's
    /// `f` in `from.parked`). Cold paths (fresh start, general argument counts)
    /// are outlined so the common yielded case stays compact.
    #[cfg(all(
        not(debug_assertions),
        not(feature = "opcode-stats"),
        feature = "lib-coroutine"
    ))]
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn switch_thread_flat_resume(
        &mut self,
        from: Gc<Thread>,
        to: Gc<Thread>,
        running: &mut Thread,
        f: &mut crate::vm::Frame,
        first: usize,
        narg: usize,
        n_ccalls: u32,
        max_stack: usize,
    ) -> Result<FlatResumeStart, StaleHandle> {
        let (slot_from, slot_to) = self.threads.get2_mut(from, to)?;
        let to_th = &mut **slot_to;
        if to_th.hooks.mask != 0 || to_th.top + EXTRA_STACK + narg > max_stack {
            return Ok(FlatResumeStart::Fallback);
        }
        if matches!(to_th.status, crate::value::ThreadStatus::Yield) {
            // `parked` is set only when `frames.len() == 3`, `continuations` is
            // empty, and frame 1 is the parked Lua closure at `savedpc > 0`.
            let Some(pf) = to_th.parked.as_ref() else {
                return Ok(FlatResumeStart::Fallback);
            };
            if pf.uv_epoch != self.upval_epoch || pf.base + 256 > to_th.stack.len() {
                return Ok(FlatResumeStart::Fallback);
            }
            let from_th = &mut **running;
            let yield_ci = to_th.frames[2];
            let dst = yield_ci.func;
            let wanted = i32::from(yield_ci.nresults);
            if wanted == 1 && narg == 1 {
                to_th.stack[dst] = from_th.stack[first];
                to_th.top = dst + 1;
            } else if wanted == 2 && narg == 2 {
                to_th.stack[dst] = from_th.stack[first];
                to_th.stack[dst + 1] = from_th.stack[first + 1];
                to_th.top = dst + 2;
            } else if wanted == 0 {
                to_th.top = dst;
            } else if !copy_flat_resume_args(slot_to, running, dst, first, narg, wanted) {
                return Ok(FlatResumeStart::Fallback);
            }
            let to_th = &mut **slot_to;
            let from_th = &mut **running;
            if let Some(next_f) = to_th.parked {
                to_th.parked = None;
                from_th.parked = Some(*f);
                *f = next_f;
            }
            to_th.frames.pop();
            to_th.status = crate::value::ThreadStatus::Ok;
            to_th.n_ccalls = n_ccalls + 1;
            to_th.nny = 0;
            to_th.tm_floor = 2;
            from_th.top = first;
            from_th.ran_since_gc = true;
            let out_bytes = from_th.extra_bytes;
            let in_bytes = to_th.extra_bytes;
            let prev_bytes = self.running_thread_bytes;
            core::mem::swap(slot_from, running);
            core::mem::swap(slot_to, running);
            self.running_thread_bytes = in_bytes;
            if out_bytes != prev_bytes {
                self.reconcile_thread_bytes(out_bytes, prev_bytes);
            }
            return Ok(FlatResumeStart::Yielded);
        }
        self.switch_thread_flat_resume_non_yield(from, to, running, first, narg, n_ccalls)
    }

    /// Cold path for [`switch_thread_flat_resume`](Self::switch_thread_flat_resume)
    /// when `to` is not in `ThreadStatus::Yield` (starts a fresh coroutine with
    /// a Lua function body, or falls back for dead/running/Rust-body threads).
    #[cfg(all(
        not(debug_assertions),
        not(feature = "opcode-stats"),
        feature = "lib-coroutine"
    ))]
    #[cold]
    #[inline(never)]
    fn switch_thread_flat_resume_non_yield(
        &mut self,
        from: Gc<Thread>,
        to: Gc<Thread>,
        running: &mut Thread,
        first: usize,
        narg: usize,
        n_ccalls: u32,
    ) -> Result<FlatResumeStart, StaleHandle> {
        let (slot_from, slot_to) = self.threads.get2_mut(from, to)?;
        if slot_to.status != crate::value::ThreadStatus::Ok
            || slot_to.frames.len() != 1
            || slot_to.top != 2
        {
            return Ok(FlatResumeStart::Fallback);
        }
        let Value::LuaFunction(cl) = slot_to.stack[1] else {
            return Ok(FlatResumeStart::Fallback);
        };
        let lf = self.lua_functions.get(cl)?;
        let fsize = usize::from(lf.data.proto.maxstacksize);
        let nfixparams = usize::from(lf.data.proto.numparams);
        let top_after = 2 + narg.max(nfixparams);
        if top_after + fsize + EXTRA_STACK >= slot_to.stack.len()
            || slot_to.frames.len() >= slot_to.frames.capacity()
        {
            return Ok(FlatResumeStart::Fallback);
        }
        if narg == 1 {
            slot_to.stack[2] = running.stack[first];
        } else if narg > 1 {
            slot_to.stack[2..2 + narg].copy_from_slice(&running.stack[first..first + narg]);
        }
        if narg < nfixparams {
            slot_to.stack[2 + narg..2 + nfixparams].fill(Value::Nil);
        }
        slot_to.top = top_after;
        slot_to.frames.push(crate::value::CallInfo::lua(
            1,
            2 + fsize,
            -1,
            crate::value::cist::FRESH,
        ));
        slot_to.n_ccalls = n_ccalls + 1;
        slot_to.nny = 0;
        slot_to.tm_floor = 0;
        running.top = first;
        let out_bytes = running.extra_bytes;
        let prev_bytes = self.running_thread_bytes;
        core::mem::swap(slot_from, running);
        slot_from.ran_since_gc = true;
        core::mem::swap(slot_to, running);
        self.running_thread_bytes = running.extra_bytes;
        if out_bytes != prev_bytes {
            self.reconcile_thread_bytes(out_bytes, prev_bytes);
        }
        Ok(FlatResumeStart::Fresh)
    }

    #[cfg(all(
        not(debug_assertions),
        not(feature = "opcode-stats"),
        feature = "lib-coroutine"
    ))]
    #[cold]
    #[inline(never)]
    fn reconcile_thread_bytes(&mut self, out_bytes: usize, prev_bytes: usize) {
        if out_bytes > prev_bytes {
            self.account_alloc(out_bytes - prev_bytes);
        } else {
            self.account_free(prev_bytes - out_bytes);
        }
    }

    /// Hot path for yielding from a flat-entered coroutine `from` back to its
    /// resumer `to` (#162): delivers `nres` results directly into `to`'s call
    /// slot `dst` (`true, ...` when `is_resume`, else `...`), parks `f` in
    /// `from` (when `park_co` is true) and restores `to`'s parked frame into `f`
    /// in place. Returns `Ok(true)` if `f` now holds the resumer's valid parked
    /// frame (and `Done`), or `Ok(false)` / `NeedPoscall` / `Overflow` via
    /// [`FlatReturnOutcome`].
    #[cfg(all(
        not(debug_assertions),
        not(feature = "opcode-stats"),
        feature = "lib-coroutine"
    ))]
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn switch_thread_flat_yield(
        &mut self,
        from: Gc<Thread>,
        to: Gc<Thread>,
        running: &mut Thread,
        f: &mut crate::vm::Frame,
        nres: usize,
        dst: usize,
        wanted: i32,
        is_resume: bool,
        max_stack: usize,
    ) -> Result<FlatReturnOutcome, StaleHandle> {
        let (slot_from, slot_to) = self.threads.get2_mut(from, to)?;
        let to_th = &mut **slot_to;
        let from_th = &mut **running;
        let co_top = from_th.top;
        let src = co_top - nres;
        if to_th.top + EXTRA_STACK + nres + 1 > max_stack || to_th.hooks.mask != 0 {
            return self.switch_thread_flat_return_finish(
                from, to, running, f, co_top, nres, dst, wanted, is_resume, max_stack,
            );
        }
        if !is_resume {
            if wanted == 1 && nres == 1 {
                to_th.stack[dst] = from_th.stack[src];
                to_th.top = dst + 1;
            } else if wanted == 0 {
                to_th.top = dst;
            } else {
                return self.switch_thread_flat_return_finish(
                    from, to, running, f, co_top, nres, dst, wanted, is_resume, max_stack,
                );
            }
        } else if wanted == 2 && nres == 1 {
            to_th.stack[dst] = Value::Boolean(true);
            to_th.stack[dst + 1] = from_th.stack[src];
            to_th.top = dst + 2;
        } else if wanted == 3 && nres == 2 {
            to_th.stack[dst] = Value::Boolean(true);
            to_th.stack[dst + 1] = from_th.stack[src];
            to_th.stack[dst + 2] = from_th.stack[src + 1];
            to_th.top = dst + 3;
        } else if wanted == 0 {
            to_th.top = dst;
        } else if wanted == 1 {
            to_th.stack[dst] = Value::Boolean(true);
            to_th.top = dst + 1;
        } else {
            return self.switch_thread_flat_return_finish(
                from, to, running, f, co_top, nres, dst, wanted, is_resume, max_stack,
            );
        }
        from_th.top = src;
        from_th.parked = (from_th.frames.len() == 3).then_some(*f);
        let resumer_parked = if let Some(rf) = to_th.parked {
            to_th.parked = None;
            *f = rf;
            true
        } else {
            false
        };
        from_th.ran_since_gc = true;
        let out_bytes = from_th.extra_bytes;
        let in_bytes = to_th.extra_bytes;
        let prev_bytes = self.running_thread_bytes;
        core::mem::swap(slot_from, running);
        core::mem::swap(slot_to, running);
        self.running_thread_bytes = in_bytes;
        if out_bytes != prev_bytes {
            self.reconcile_thread_bytes(out_bytes, prev_bytes);
        }
        Ok(if resumer_parked {
            FlatReturnOutcome::Done
        } else {
            FlatReturnOutcome::DoneReload
        })
    }

    /// Cold/general path for [`switch_thread_flat_yield`](Self::switch_thread_flat_yield)
    /// and [`switch_thread_flat_return`](Self::switch_thread_flat_return): handles
    /// general `wanted`/`MULTRET`, stack growth, hooks, and overflow.
    #[cfg(all(
        not(debug_assertions),
        not(feature = "opcode-stats"),
        feature = "lib-coroutine"
    ))]
    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn switch_thread_flat_return_finish(
        &mut self,
        from: Gc<Thread>,
        to: Gc<Thread>,
        running: &mut Thread,
        f: &crate::vm::Frame,
        co_top: usize,
        nres: usize,
        dst: usize,
        wanted: i32,
        is_resume: bool,
        max_stack: usize,
    ) -> Result<FlatReturnOutcome, StaleHandle> {
        running.parked = (running.frames.len() == 3).then_some(*f);
        // Restore `running.top` before calling `switch_thread_flat_return`.
        running.top = co_top;
        self.switch_thread_flat_return(from, to, running, nres, dst, wanted, is_resume, max_stack)
    }

    /// General path for swapping back from a flat-entered coroutine `from` to
    /// its resumer `to` (#162), delivering `nres` results into `dst` (for
    /// returns, general yields, `MULTRET`, hooks, or overflow).
    #[cfg(all(
        not(debug_assertions),
        not(feature = "opcode-stats"),
        feature = "lib-coroutine"
    ))]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn switch_thread_flat_return(
        &mut self,
        from: Gc<Thread>,
        to: Gc<Thread>,
        running: &mut Thread,
        nres: usize,
        dst: usize,
        wanted: i32,
        is_resume: bool,
        max_stack: usize,
    ) -> Result<FlatReturnOutcome, StaleHandle> {
        let (slot_from, slot_to) = self.threads.get2_mut(from, to)?;
        let co_top = running.top;
        let src = co_top - nres;
        running.top = src;
        slot_to.parked = None;
        let total = nres + usize::from(is_resume);
        let overflow = slot_to.top + EXTRA_STACK + nres + 1 > max_stack
            || (wanted < 0 && dst + total + EXTRA_STACK > max_stack);
        let mut grown = 0;
        let outcome = if overflow {
            FlatReturnOutcome::Overflow
        } else if slot_to.hooks.mask != 0 {
            let prev_top = slot_to.top;
            if slot_to.stack.len() <= prev_top + nres + 1 + EXTRA_STACK {
                let old_bytes = slot_to.extra_bytes;
                let new_len = (prev_top + nres + 1 + EXTRA_STACK + 8).min(max_stack + EXTRA_STACK);
                slot_to.stack.resize(new_len, Value::Nil);
                slot_to.refresh_extra_bytes();
                grown = slot_to.extra_bytes - old_bytes;
            }
            if nres == 1 {
                slot_to.stack[prev_top] = running.stack[src];
            } else if nres > 1 {
                slot_to.stack[prev_top..prev_top + nres]
                    .copy_from_slice(&running.stack[src..co_top]);
            }
            slot_to.top = prev_top + nres;
            FlatReturnOutcome::NeedPoscall
        } else {
            if !is_resume {
                let w = if wanted < 0 { nres } else { wanted as usize };
                if wanted < 0 && slot_to.stack.len() <= dst + w + EXTRA_STACK {
                    let old_bytes = slot_to.extra_bytes;
                    let new_len = (dst + w + EXTRA_STACK + 8).min(max_stack + EXTRA_STACK);
                    slot_to.stack.resize(new_len, Value::Nil);
                    slot_to.refresh_extra_bytes();
                    grown = slot_to.extra_bytes - old_bytes;
                }
                let copy = nres.min(w);
                if copy == 1 {
                    slot_to.stack[dst] = running.stack[src];
                } else if copy > 1 {
                    slot_to.stack[dst..dst + copy].copy_from_slice(&running.stack[src..src + copy]);
                }
                if copy < w {
                    slot_to.stack[dst + copy..dst + w].fill(Value::Nil);
                }
                slot_to.top = dst + w;
            } else if wanted == 0 {
                slot_to.top = dst;
            } else {
                let w = if wanted < 0 {
                    nres + 1
                } else {
                    wanted as usize
                };
                if wanted < 0 && slot_to.stack.len() <= dst + w + EXTRA_STACK {
                    let old_bytes = slot_to.extra_bytes;
                    let new_len = (dst + w + EXTRA_STACK + 8).min(max_stack + EXTRA_STACK);
                    slot_to.stack.resize(new_len, Value::Nil);
                    slot_to.refresh_extra_bytes();
                    grown = slot_to.extra_bytes - old_bytes;
                }
                slot_to.stack[dst] = Value::Boolean(true);
                let copy = nres.min(w - 1);
                if copy == 1 {
                    slot_to.stack[dst + 1] = running.stack[src];
                } else if copy > 1 {
                    slot_to.stack[dst + 1..dst + 1 + copy]
                        .copy_from_slice(&running.stack[src..src + copy]);
                }
                if 1 + copy < w {
                    slot_to.stack[dst + 1 + copy..dst + w].fill(Value::Nil);
                }
                slot_to.top = dst + w;
            }
            FlatReturnOutcome::DoneReload
        };

        let out_bytes = running.extra_bytes;
        let prev_bytes = self.running_thread_bytes;
        core::mem::swap(slot_from, running);
        slot_from.ran_since_gc = true;
        core::mem::swap(slot_to, running);
        self.running_thread_bytes = running.extra_bytes;
        if out_bytes != prev_bytes {
            self.reconcile_thread_bytes(out_bytes, prev_bytes);
        }
        if grown != 0 {
            self.account_alloc(grown);
        }
        Ok(outcome)
    }

    /// Moves `obj` into the heap and returns its handle. The object is
    /// allocated with the collector's current white (`luaC_newobj`), so a
    /// sweep that is still running does not free it.
    pub(crate) fn alloc<T: HeapObject>(&mut self, obj: T) -> Gc<T> {
        self.account_alloc(object_bytes(&obj));
        let white = self.gc.current_white;
        T::arena_mut(self).insert_colored(obj, white)
    }

    /// Allocates a table with `narray` array slots and `nhash` hash capacity,
    /// reusing pooled buffers when available.
    #[inline]
    pub(crate) fn alloc_table(&mut self, narray: usize, nhash: usize) -> Gc<Table> {
        let table = self.table_pool.alloc_table(narray, nhash);
        self.alloc(table)
    }

    /// Allocates a thread whose body is `f`, reusing a pooled thread if one
    /// is available.
    #[inline]
    pub(crate) fn alloc_thread(&mut self, f: Value, hooks: crate::value::HookState) -> Gc<Thread> {
        let thread = self.thread_pool.alloc_thread(f, hooks);
        self.alloc(thread)
    }

    /// Estimated bytes the next [`alloc_thread`](Self::alloc_thread) call will
    /// charge to [`total_bytes`](Self::total_bytes) and [`debt`](Self::debt).
    /// Used by the in-place `coroutine.create` and `coroutine.wrap` fast paths
    /// (#151) to check debt and memory headroom before allocating.
    #[cfg(all(feature = "lib-coroutine", not(feature = "opcode-stats")))]
    #[inline]
    pub(crate) fn next_thread_bytes(&self) -> usize {
        if let Some(th) = self.thread_pool.threads.last() {
            object_bytes(th)
        } else {
            size_of::<Thread>()
                + (crate::vm::BASIC_STACK_SIZE + EXTRA_STACK) * size_of::<Value>()
                + 8 * size_of::<crate::value::CallInfo>()
        }
    }

    /// Drops any pooled table and thread buffers (used by full/emergency collections).
    pub(crate) fn clear_table_pool(&mut self) {
        self.table_pool.clear();
        self.thread_pool.clear();
    }

    /// The object `h` names.
    #[inline(always)]
    pub(crate) fn get<T: HeapObject>(&self, h: Gc<T>) -> Result<&T, StaleHandle> {
        T::arena(self).get(h)
    }

    /// The object `h` names, mutably. Only for object kinds whose stores
    /// need no write barrier ([`NoBarrier`]); the others are changed
    /// through the barrier-aware setters below.
    #[inline]
    pub(crate) fn get_mut<T: NoBarrier>(&mut self, h: Gc<T>) -> Result<&mut T, StaleHandle> {
        T::arena_mut(self).get_mut(h)
    }

    /// Whether `h` names a live object.
    // Used by tests.
    #[allow(dead_code)]
    #[inline]
    pub(crate) fn contains<T: HeapObject>(&self, h: Gc<T>) -> bool {
        T::arena(self).contains(h)
    }

    /// Marks the string `h` as a fixed object (`luaC_fix`): always old,
    /// never marked and never swept, in both incremental and generational
    /// modes, while remaining interned so [`new_string`](Self::new_string)
    /// still finds it. Idempotent if `h` is already fixed.
    pub(crate) fn fix_string(&mut self, h: Gc<LuaString>) {
        if let Ok(Some(s)) = self.strings.fix(h) {
            self.gc.fixed_bytes += object_bytes(s);
        }
    }

    /// Interns a short string (`bytes.len() <= MAX_SHORT_LEN`) and returns
    /// both the handle and its hash.
    #[inline]
    pub(crate) fn new_short_string(&mut self, bytes: &[u8]) -> (Gc<LuaString>, u32) {
        debug_assert!(bytes.len() <= MAX_SHORT_LEN);
        let hash = hash_bytes(bytes, self.string_seed);
        // Look up before copying the bytes: most short strings already exist.
        let slot_idx = match self.interned.find_or_slot(&self.strings, bytes, hash) {
            Ok(h) => {
                let dead = self.gc.current_white.other_white();
                if self.strings.color(h) == Ok(dead) {
                    let _ = self.strings.set_color(h, self.gc.current_white);
                }
                return (h, hash);
            }
            Err(slot_idx) => slot_idx,
        };
        let h = self.alloc(LuaString::new_short(bytes, hash));
        self.interned.insert_at(slot_idx, hash, h, &self.strings);
        (h, hash)
    }

    /// The Lua string with these bytes (`luaS_newlstr`). Short strings are
    /// interned: equal short strings always get the same handle. Long strings
    /// are always new objects.
    #[inline]
    pub(crate) fn new_string(&mut self, bytes: &[u8]) -> Gc<LuaString> {
        if bytes.len() > MAX_SHORT_LEN {
            // Long strings are hashed lazily, when first used as a key.
            return self.alloc(LuaString::new_long(bytes, self.string_seed));
        }
        self.new_short_string(bytes).0
    }

    /// Creates a Lua string from an owned `Vec<u8>`, avoiding an extra
    /// allocation and copy when the string is long.
    #[inline]
    pub(crate) fn new_string_owned(&mut self, bytes: Vec<u8>) -> Gc<LuaString> {
        if bytes.len() > MAX_SHORT_LEN {
            return self.alloc(LuaString::new_long_owned(bytes, self.string_seed));
        }
        self.new_short_string(&bytes).0
    }

    /// Whether two strings are equal (`luaS_eqstr`): short strings by
    /// handle, long strings by length and content (`luaS_eqlngstr`, which
    /// does not hash them either).
    pub(crate) fn str_eq(&self, a: Gc<LuaString>, b: Gc<LuaString>) -> Result<bool, StaleHandle> {
        let (sa, sb) = (self.get(a)?, self.get(b)?);
        if a == b {
            return Ok(true);
        }
        Ok(sa.kind() == StringKind::Long
            && sb.kind() == StringKind::Long
            && sa.as_bytes() == sb.as_bytes())
    }

    /// Raw equality of two values (`luaV_rawequalobj`, `rawequal`): numbers
    /// by mathematical value (`1 == 1.0`), strings by content, other objects
    /// by identity. No metamethods.
    pub(crate) fn raw_equal(&self, a: Value, b: Value) -> Result<bool, StaleHandle> {
        Ok(match (a, b) {
            (Value::Nil, Value::Nil) => true,
            (Value::Boolean(x), Value::Boolean(y)) => x == y,
            (Value::Integer(x), Value::Integer(y)) => x == y,
            (Value::Float(x), Value::Float(y)) => x == y,
            (Value::Integer(i), Value::Float(f)) | (Value::Float(f), Value::Integer(i)) => {
                num_eq(Number::Int(i), Number::Float(f))
            }
            (Value::String(x), Value::String(y)) => return self.str_eq(x, y),
            (Value::Table(x), Value::Table(y)) => x == y,
            (Value::LuaFunction(x), Value::LuaFunction(y)) => x == y,
            (Value::RustFunction(x), Value::RustFunction(y)) => x == y,
            (Value::Userdata(x), Value::Userdata(y)) => x == y,
            (Value::Thread(x), Value::Thread(y)) => x == y,
            (Value::LightUserdata(x), Value::LightUserdata(y)) => x == y,
            _ => false,
        })
    }

    /// The string arena, for tests that call [`Table`] methods directly.
    #[cfg(test)]
    pub(crate) fn strings_for_tests(&self) -> &Arena<LuaString> {
        &self.strings
    }

    /// Fast in-place sort of `t[1..=n]` for `table.sort` (see
    /// [`Table::sort_array_fast`]). Returns `Ok(true)` if sorted, `Ok(false)`
    /// if the caller should fall back to `auxsort`.
    #[cfg(feature = "lib-table")]
    pub(crate) fn table_sort_fast(&mut self, t: Gc<Table>, n: usize) -> Result<bool, StaleHandle> {
        self.tables.get_mut(t)?.sort_array_fast(&self.strings, n)
    }

    /// Fast path for 2-argument `table.insert(t, v)` when `t` has no
    /// metatable and `t[#t + 1]` fits in the array part. Returns `Ok(Some(e))`
    /// with the target index if the table has no metatable but needs a
    /// resize/hash insert, `Ok(None)` if already written, or `Err(None)`
    /// (represented via enum) if the table has a metatable.
    #[cfg(feature = "lib-table")]
    #[inline]
    pub(crate) fn table_insert_end_fast(
        &mut self,
        t: Gc<Table>,
        v: Value,
    ) -> Result<Option<i64>, StaleHandle> {
        let seed = self.seed as u32;
        let tbl = self.tables.get_mut(t)?;
        if tbl.metatable().is_some() {
            return Ok(Some(0)); // sentinel: has metatable, use slow path
        }
        let e = tbl.len(seed).wrapping_add(1);
        if e >= 1
            && (e as usize) <= tbl.array_size()
            && tbl.array_replace((e as usize) - 1, v).is_some()
        {
            if !v.is_nil() {
                tbl.set_len_hint(e as u32);
            }
            self.barrier_back(t, v);
            return Ok(None);
        }
        // No metatable, but needs array resize or hash insert at `e` (e != 0
        // unless #t == -1 which can't happen since len >= 0, wait: len == i64::MAX
        // wraps to i64::MIN != 0).
        Ok(Some(e))
    }

    /// Fast path for 1-argument `table.remove(t)` when `t` has no metatable
    /// and `#t` is in `1..=array_size`. Returns `Ok(Some(removed))` if handled,
    /// `Ok(None)` to fall back to the general path.
    #[cfg(feature = "lib-table")]
    #[inline]
    pub(crate) fn table_remove_end_fast(
        &mut self,
        t: Gc<Table>,
    ) -> Result<Option<Value>, StaleHandle> {
        let seed = self.seed as u32;
        let tbl = self.tables.get_mut(t)?;
        if tbl.metatable().is_some() {
            return Ok(None);
        }
        let size = tbl.len(seed);
        if size >= 1 && (size as usize) <= tbl.array_size() {
            if let Some(res) = tbl.array_replace((size as usize) - 1, Value::Nil) {
                tbl.set_len_hint((size - 1) as u32);
                return Ok(Some(res));
            }
        }
        Ok(None)
    }

    /// `t[key]` without metamethods (`rawget`).
    #[inline]
    pub(crate) fn table_get(&self, t: Gc<Table>, key: Value) -> Result<Value, StaleHandle> {
        self.tables.get(t)?.get(&self.strings, key)
    }

    /// `t[k]` for an integer key without metamethods (`luaH_getint`).
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn table_get_int(&self, t: Gc<Table>, k: i64) -> Result<Value, StaleHandle> {
        Ok(self.tables.get(t)?.get_int(k))
    }

    /// `t[key]` for a short-string key with its precomputed hash (see
    /// [`Table::get_short_str`]).
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn table_get_short_str(
        &self,
        t: Gc<Table>,
        key: Gc<LuaString>,
        hash: u32,
    ) -> Result<Value, StaleHandle> {
        Ok(self.tables.get(t)?.get_short_str(key, hash))
    }

    /// Stores `value` into an existing non-nil integer key `k` of `t` with
    /// one lookup and the backward barrier for `value` (`luaV_fastseti`);
    /// returns whether it did.
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn table_set_int_existing(
        &mut self,
        t: Gc<Table>,
        k: i64,
        value: Value,
    ) -> Result<bool, StaleHandle> {
        let done = self.tables.get_mut(t)?.set_int_existing(k, value);
        if done {
            self.barrier_back(t, value);
        }
        Ok(done)
    }

    /// Fast integer table store for `OP_SETI` and `OP_SETTABLE`: writes in
    /// place when `k` is in the array part and either non-nil or the table
    /// has no metatable, or inserts directly when the table has no
    /// metatable.
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn table_fast_set_int(
        &mut self,
        t: Gc<Table>,
        k: i64,
        value: Value,
    ) -> Result<bool, TableError> {
        let budget = self.remaining_budget();
        let table = self.tables.get_mut(t)?;
        if let Some(done) = table.array_set_int(k, value) {
            if done {
                self.barrier_back(t, value);
            }
            return Ok(done);
        }
        let before = table.heap_bytes();
        let done = table.fast_set_int_fallback(&self.strings, k, value, budget)?;
        let after = table.heap_bytes();
        if before != after {
            self.account_growth(before, after);
        }
        if done {
            self.barrier_back(t, value);
        }
        Ok(done)
    }

    /// Fast table store for `OP_SETTABLE`: updates an existing non-nil
    /// field or inserts directly when `t` has no metatable.
    #[inline]
    pub(crate) fn table_fast_set(
        &mut self,
        t: Gc<Table>,
        key: Value,
        value: Value,
    ) -> Result<bool, TableError> {
        let budget = self.remaining_budget();
        let table = self.tables.get_mut(t)?;
        let before = table.heap_bytes();
        let done = table.fast_set(&self.strings, key, value, budget)?;
        let after = table.heap_bytes();
        if before != after {
            self.account_growth(before, after);
        }
        if done {
            self.barrier_back(t, key);
            self.barrier_back(t, value);
        }
        Ok(done)
    }

    /// Fast short-string store for `OP_SETFIELD` / `OP_SETTABUP`: updates an
    /// existing non-nil field or inserts directly at an empty main position
    /// in place, and falls back to [`Table::fast_set_short_str_insert`] when
    /// `t` has no metatable.
    /// Zero-call inline short-string table write when no GC barrier is needed:
    /// - if the table is not black, accepts any value AND inserts into empty
    ///   `KEY_NIL` main-position slots (fresh table constructors `{x = x, y = y}`);
    /// - if the table is black, overwrites an existing non-nil slot when `value`
    ///   is not collectable.
    #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
    #[inline(always)]
    pub(crate) fn table_set_fast_short_str_nobarrier(
        &mut self,
        t: Gc<Table>,
        key: Gc<LuaString>,
        hash: u32,
        value: Value,
    ) -> bool {
        let Ok((tbl, color)) = self.tables.get_mut_with_color(t) else {
            return false;
        };
        let not_black = color != Color::Black;
        if !not_black && value.gc_ref().is_some() {
            return false;
        }
        tbl.set_fast_short_str_nobarrier(key, hash, value, not_black)
    }

    /// Zero-call inline store of a non-collectable value into an array slot
    /// (no GC barrier or resize needed): a non-nil entry, or a nil slot of a
    /// table without a metatable (`Table::set_existing_array_nocoll`).
    #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
    #[inline(always)]
    pub(crate) fn table_set_existing_array_nocoll(
        &mut self,
        t: Gc<Table>,
        key: i64,
        value: Value,
    ) -> bool {
        if value.gc_ref().is_some() {
            return false;
        }
        self.tables
            .get_mut(t)
            .is_ok_and(|tbl| tbl.set_existing_array_nocoll(key, value))
    }

    /// Looks up an already-interned short string without allocating, returning
    /// its handle and precomputed hash if present.
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    pub(crate) fn find_short_str(&self, bytes: &[u8]) -> Option<(Gc<LuaString>, u32)> {
        let hash = hash_bytes(bytes, self.string_seed);
        let h = self.interned.find(&self.strings, bytes, hash)?;
        Some((h, hash))
    }

    /// Writes `value` into 0-based array slot `idx` of `t` without resizing,
    /// applying the backward GC barrier (`luaC_barrierback`) when `value` is
    /// collectable. Returns `Ok(Some(old))` if `idx` is inside the array part,
    /// or `Ok(None)` if `idx` is out of bounds.
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    #[inline(always)]
    pub(crate) fn table_set_array_slot(
        &mut self,
        t: Gc<Table>,
        idx: usize,
        value: Value,
    ) -> Result<Option<Value>, StaleHandle> {
        let (tbl, color) = self.tables.get_mut_with_color(t)?;
        let Some(old) = tbl.array_replace(idx, value) else {
            return Ok(None);
        };
        if color == Color::Black && value.gc_ref().is_some() {
            self.barrier_back(t, value);
        }
        Ok(Some(old))
    }

    /// Runs `f` on a view of the contiguous 0-based array slots `start..end`
    /// of `t` for a hot-loop batch, then enforces the backward GC barrier
    /// (`luaC_barrierback`) when `may_write_collectable` is `true` and `t` is
    /// black. Callers must ensure `start <= end <= t.array_size()`.
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    #[inline(always)]
    pub(crate) fn table_array_batch_mut<R>(
        &mut self,
        t: Gc<Table>,
        start: usize,
        end: usize,
        may_write_collectable: bool,
        f: impl FnOnce(ArrayViewMut<'_>) -> R,
    ) -> Result<R, StaleHandle> {
        let (tbl, color) = self.tables.get_mut_with_color(t)?;
        let mut view = tbl.array_view_mut();
        let res = f(view.range_mut(start..end));
        if may_write_collectable && color == Color::Black {
            self.barrier_back_array_range(t, start, end);
        }
        Ok(res)
    }

    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    #[cold]
    #[inline(never)]
    fn barrier_back_array_range(&mut self, t: Gc<Table>, start: usize, end: usize) {
        let len = match self.tables.get(t) {
            Ok(tbl) => tbl.array_size().min(end),
            Err(_) => return,
        };
        for idx in start..len {
            let v = match self.tables.get(t) {
                Ok(tbl) => tbl.array_view().at(idx),
                Err(_) => return,
            };
            if v.gc_ref().is_some() {
                self.barrier_back(t, v);
                if self.tables.color(t) != Ok(Color::Black) {
                    return;
                }
            }
        }
    }

    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn table_fast_set_short_str(
        &mut self,
        t: Gc<Table>,
        key: Gc<LuaString>,
        hash: u32,
        value: Value,
    ) -> Result<bool, TableError> {
        let budget = self.remaining_budget();
        let table = self.tables.get_mut(t)?;
        if let Some((done, inserted_key)) = table.fast_set_short_str_in_place(key, hash, value) {
            if done {
                if inserted_key {
                    self.barrier_back(t, Value::String(key));
                }
                self.barrier_back(t, value);
            }
            return Ok(done);
        }
        let before = table.heap_bytes();
        table.fast_set_short_str_insert(&self.strings, key, hash, value, budget)?;
        let after = table.heap_bytes();
        if before != after {
            self.account_growth(before, after);
        }
        if !value.is_nil() {
            self.barrier_back(t, Value::String(key));
            self.barrier_back(t, value);
        }
        Ok(true)
    }

    /// Stores `value` into an existing non-nil field of `t` with one lookup
    /// and the backward barrier for `value` (the key is already in the
    /// table); returns whether it did (see [`Table::set_existing`]). The
    /// table does not change size, so nothing is accounted.
    #[inline]
    pub(crate) fn table_set_existing(
        &mut self,
        t: Gc<Table>,
        key: Value,
        hash: Option<u32>,
        value: Value,
    ) -> Result<bool, StaleHandle> {
        let done = self
            .tables
            .get_mut(t)?
            .set_existing(&self.strings, key, hash, value)?;
        if done {
            self.barrier_back(t, value);
        }
        Ok(done)
    }

    /// `t[key] = value` without metamethods (`rawset`). Growing or shrinking
    /// the table is counted in [`total_bytes`](Self::total_bytes).
    #[inline]
    pub(crate) fn table_set(
        &mut self,
        t: Gc<Table>,
        key: Value,
        value: Value,
    ) -> Result<(), TableError> {
        self.table_set_with_hash(t, key, None, value)
    }

    /// [`table_set`](Self::table_set) with an optional precomputed
    /// short-string `hash`.
    pub(crate) fn table_set_with_hash(
        &mut self,
        t: Gc<Table>,
        key: Value,
        hash: Option<u32>,
        value: Value,
    ) -> Result<(), TableError> {
        let budget = self.remaining_budget();
        let table = self.tables.get_mut(t)?;
        let before = table.heap_bytes();
        let result = table.set_with_hash(&self.strings, key, hash, value, budget);
        let after = table.heap_bytes();
        if before != after {
            self.account_growth(before, after);
        }
        if result.is_ok() {
            self.barrier_back(t, key);
            self.barrier_back(t, value);
        }
        result
    }

    /// `t[k] = value` for an integer key without metamethods
    /// (`luaH_setint`), with the table's backward barrier. Growing the
    /// table is counted in [`total_bytes`](Self::total_bytes).
    pub(crate) fn table_set_int(
        &mut self,
        t: Gc<Table>,
        k: i64,
        value: Value,
    ) -> Result<(), TableError> {
        let budget = self.remaining_budget();
        let table = self.tables.get_mut(t)?;
        let before = table.heap_bytes();
        let result = table.set_int(&self.strings, k, value, budget);
        let after = table.heap_bytes();
        if before != after {
            self.account_growth(before, after);
        }
        if result.is_ok() {
            self.barrier_back(t, value);
        }
        result
    }

    /// Sets a contiguous batch of values into the array part for `OP_SETLIST`.
    #[inline]
    pub(crate) fn table_set_list(
        &mut self,
        t: Gc<Table>,
        last: usize,
        values: &[Value],
    ) -> Result<(), TableError> {
        let budget = self.remaining_budget();
        let is_black = self.tables.color(t) == Ok(Color::Black);
        let (growth, result) = {
            let table = self.tables.get_mut(t)?;
            let before = table.heap_bytes();
            let result = if last > table.array_size()
                && !self.table_pool.grow_list_array(table, last, budget)?
            {
                table
                    .resize_array(&self.strings, last, budget)
                    .and_then(|()| table.set_list(&self.strings, last, values, budget))
            } else {
                table.set_list(&self.strings, last, values, budget)
            };
            let after = table.heap_bytes();
            ((before != after).then_some((before, after)), result)
        };
        if let Some((before, after)) = growth {
            self.account_growth(before, after);
        }
        if result.is_ok() && is_black {
            for &v in values {
                self.barrier_back(t, v);
            }
        }
        result
    }

    /// Counts a buffer that grew from `before` to `after` bytes.
    fn account_growth(&mut self, before: usize, after: usize) {
        if after >= before {
            self.account_alloc(after - before);
        } else {
            self.account_free(before - after);
        }
    }

    /// Sets the metatable of table `t`.
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn set_metatable_table(
        &mut self,
        t: Gc<Table>,
        mt: Option<Gc<Table>>,
    ) -> Result<(), StaleHandle> {
        self.tables.get_mut(t)?.set_metatable(mt);
        // `luaC_objbarrier` tests `isblack(p)` inline: only a black table
        // needs the barrier, and a fresh one never is (#149).
        if let Some(mt) = mt {
            if self.tables.color(t) == Ok(arena::Color::Black) {
                self.barrier(GcRef::Table(t), Value::Table(mt));
            }
        }
        Ok(())
    }

    /// Sets the metatable of the table or userdata `obj` (the object part
    /// of `lua_setmetatable`), with the forward barrier
    /// (`luaC_objbarrier`). Returns `false` for values of other types,
    /// whose metatables are per type (`State::type_metatables`, which are
    /// roots and need no barrier). The caller then calls
    /// [`check_finalizer`](Self::check_finalizer).
    pub(crate) fn set_metatable(
        &mut self,
        obj: Value,
        mt: Option<Gc<Table>>,
    ) -> Result<bool, StaleHandle> {
        let parent = match obj {
            Value::Table(t) => {
                self.tables.get_mut(t)?.set_metatable(mt);
                GcRef::Table(t)
            }
            Value::Userdata(u) => {
                self.userdata.get_mut(u)?.metatable = mt;
                GcRef::Userdata(u)
            }
            _ => return Ok(false),
        };
        if let Some(mt) = mt {
            self.barrier(parent, Value::Table(mt));
        }
        Ok(true)
    }

    /// The user value `n` (from 1) of userdata `u` (`lua_getiuservalue`
    /// without the stack), or `None` if `u` has no user value `n` (the
    /// reference's `LUA_TNONE`).
    pub(crate) fn user_value(
        &self,
        u: Gc<Userdata>,
        n: usize,
    ) -> Result<Option<Value>, StaleHandle> {
        let ud = self.userdata.get(u)?;
        Ok(n.checked_sub(1)
            .and_then(|i| ud.user_values.get(i))
            .copied())
    }

    /// Sets user value `n` (from 1) of userdata `u` (`lua_setiuservalue`),
    /// with the backward barrier. Returns `false` if `u` has no user value
    /// `n`.
    pub(crate) fn set_user_value(
        &mut self,
        u: Gc<Userdata>,
        n: usize,
        value: Value,
    ) -> Result<bool, StaleHandle> {
        let ud = self.userdata.get_mut(u)?;
        let Some(slot) = n.checked_sub(1).and_then(|i| ud.user_values.get_mut(i)) else {
            return Ok(false);
        };
        *slot = value;
        self.barrier_back_ref(GcRef::Userdata(u), value);
        Ok(true)
    }

    /// Sets upvalue `n` (from 1) of the Rust function `f` to `value`
    /// (`lua_setupvalue` on a C closure), with the forward barrier.
    /// Returns `false` if `f` has no upvalue `n`.
    #[cfg_attr(
        not(any(feature = "lib-debug", feature = "lib-string")),
        allow(dead_code)
    )]
    pub(crate) fn set_rust_upvalue(
        &mut self,
        f: Gc<RustFunction>,
        n: usize,
        value: Value,
    ) -> Result<bool, StaleHandle> {
        let func = self.rust_functions.get_mut(f)?;
        let Some(slot) = n.checked_sub(1).and_then(|i| func.upvalues.get_mut(i)) else {
            return Ok(false);
        };
        *slot = value;
        self.barrier(GcRef::RustFunction(f), value);
        Ok(true)
    }

    /// Makes upvalue `n` (from 1) of the Lua function `f` refer to `uv`
    /// (`lua_upvaluejoin`), with the forward barrier. Returns `false` if
    /// `f` has no upvalue `n`.
    #[cfg_attr(not(feature = "lib-debug"), allow(dead_code))]
    pub(crate) fn join_upvalue(
        &mut self,
        f: Gc<LuaFunction>,
        n: usize,
        uv: Gc<Upvalue>,
    ) -> Result<bool, StaleHandle> {
        let func = self.lua_functions.get_mut(f)?;
        let Some(slot) = n.checked_sub(1).and_then(|i| func.upvals.get_mut(i)) else {
            return Ok(false);
        };
        *slot = uv;
        self.upval_epoch = self.upval_epoch.wrapping_add(1);
        self.object_barrier(GcRef::LuaFunction(f), GcRef::Upvalue(uv));
        Ok(true)
    }

    /// The payload of userdata `u` as a `T` (`luaL_checkudata`'s type
    /// check against the payload type), or `None` if the userdata has no
    /// payload or a payload of another type. The borrow holds
    /// [`self`](Heap) immutably, so it must be dropped before anything
    /// stores into the heap.
    pub(crate) fn userdata_payload<T: Payload>(
        &self,
        u: Gc<Userdata>,
    ) -> Result<Option<&T>, StaleHandle> {
        Ok(self
            .userdata
            .get(u)?
            .payload
            .as_deref()
            .and_then(<dyn Payload>::downcast_ref))
    }

    /// Runs `f` on the payload of userdata `u` as a `&mut T` and returns
    /// its result, or `None` (without calling `f`) if the userdata has no
    /// payload or a payload of another type. A change of the payload's
    /// [`heap_bytes`](Payload::heap_bytes) (a buffer that grew) is counted
    /// after `f` returns, so the heap's estimate stays exact and freeing
    /// the userdata subtracts what was added. The payload holds no Lua
    /// values, so no write barrier is needed.
    pub(crate) fn userdata_payload_mut<T: Payload, R>(
        &mut self,
        u: Gc<Userdata>,
        f: impl FnOnce(&mut T) -> R,
    ) -> Result<Option<R>, StaleHandle> {
        let Some(payload) = self.userdata.get_mut(u)?.payload.as_deref_mut() else {
            return Ok(None);
        };
        let Some(typed) = payload.downcast_mut::<T>() else {
            return Ok(None);
        };
        let before = typed.heap_bytes();
        let result = f(typed);
        let after = typed.heap_bytes();
        self.account_growth(before, after);
        Ok(Some(result))
    }

    /// Assigns `value` to the upvalue `uv` if it is closed, with the
    /// forward barrier, and returns `None`. An open upvalue is not changed:
    /// its location (thread and stack slot) is returned for the caller to
    /// write, because the running thread lives outside the heap.
    /// Zero-call inline write to a closed upvalue when `value` is not
    /// collectable (no GC barrier needed).
    #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
    #[inline(always)]
    pub(crate) fn upvalue_set_closed_nocoll(&mut self, uv: Gc<Upvalue>, value: Value) -> bool {
        if value.gc_ref().is_some() {
            return false;
        }
        if let Ok(Upvalue::Closed(slot)) = self.upvalues.get_mut(uv) {
            *slot = value;
            return true;
        }
        false
    }

    pub(crate) fn upvalue_set(
        &mut self,
        uv: Gc<Upvalue>,
        value: Value,
    ) -> Result<Option<(Gc<Thread>, usize)>, StaleHandle> {
        match self.upvalues.get_mut(uv)? {
            Upvalue::Closed(slot) => *slot = value,
            &mut Upvalue::Open { thread, index } => return Ok(Some((thread, index))),
        }
        self.barrier(GcRef::Upvalue(uv), value);
        Ok(None)
    }

    /// Closes the upvalue `uv` with `value`, the value of its stack slot
    /// (`luaF_closeupval`), with the forward barrier.
    pub(crate) fn close_upvalue(
        &mut self,
        uv: Gc<Upvalue>,
        value: Value,
    ) -> Result<(), StaleHandle> {
        *self.upvalues.get_mut(uv)? = Upvalue::Closed(value);
        self.barrier(GcRef::Upvalue(uv), value);
        Ok(())
    }

    /// The entry after `key` in a traversal of `t` (`next`).
    // For `next` (#10).
    #[allow(dead_code)]
    pub(crate) fn table_next(
        &self,
        t: Gc<Table>,
        key: Value,
    ) -> Result<Option<(Value, Value)>, TableError> {
        self.tables.get(t)?.next(&self.strings, key)
    }

    /// Records the base library's `next` and `ipairs_aux` handles for generic
    /// `for` hot-loop identity guards (not traced; generational `Gc` handles
    /// cannot alias recycled slots).
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    pub(crate) fn set_base_iterators(
        &mut self,
        next: Option<Gc<RustFunction>>,
        ipairs_aux: Option<Gc<RustFunction>>,
    ) {
        self.base_next = next;
        self.base_ipairs_aux = ipairs_aux;
    }

    /// Handle of the base library's `next` function, if opened.
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    #[inline(always)]
    pub(crate) fn base_next(&self) -> Option<Gc<RustFunction>> {
        self.base_next
    }

    /// Handle of the base library's `ipairs` iterator (`ipairs_aux`), if opened.
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    #[inline(always)]
    pub(crate) fn base_ipairs_aux(&self) -> Option<Gc<RustFunction>> {
        self.base_ipairs_aux
    }

    /// Traversal position after `key` in `t` (`findindex` of `luaH_next`), for
    /// hot-loop `pairs`/`next` kernels.
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    #[inline]
    pub(crate) fn table_next_position(
        &self,
        t: Gc<Table>,
        key: Value,
    ) -> Result<usize, TableError> {
        self.tables.get(t)?.next_position(&self.strings, key)
    }

    /// A border of `t` (`#t` without metamethods, `rawlen`); a border in
    /// the hash part is searched with the global seed (`luaH_getn`).
    pub(crate) fn table_len(&self, t: Gc<Table>) -> Result<i64, StaleHandle> {
        Ok(self.tables.get(t)?.len(self.string_seed))
    }

    /// Gives the array part of `t` at least `size` slots, keeping its hash
    /// part (`luaH_resizearray` from `OP_SETLIST`). The growth is counted
    /// in [`total_bytes`](Self::total_bytes).
    #[cfg(test)]
    pub(crate) fn table_resize_array(
        &mut self,
        t: Gc<Table>,
        size: usize,
    ) -> Result<(), TableError> {
        let budget = self.remaining_budget();
        let table = self.tables.get_mut(t)?;
        let before = table.heap_bytes();
        let result = table.resize_array(&self.strings, size, budget);
        let after = table.heap_bytes();
        self.account_growth(before, after);
        result
    }

    /// The bytes of every object in the heap, recounted from scratch. The
    /// tests compare it with [`total_bytes`](Self::total_bytes) (plus the
    /// running thread's buffers) to catch accounting drift.
    #[cfg(test)]
    pub(crate) fn recount_bytes(&self) -> usize {
        fn sum<T: HeapObject>(arena: &Arena<T>) -> usize {
            arena.iter().map(|(_, o)| object_bytes(o)).sum()
        }
        sum(&self.strings)
            + sum(&self.tables)
            + sum(&self.lua_functions)
            + sum(&self.rust_functions)
            + sum(&self.userdata)
            + sum(&self.threads)
            + sum(&self.protos)
            + sum(&self.upvalues)
    }

    /// Frees the object `h` names. Only tests use this; the collector frees
    /// objects with `Arena::sweep`.
    #[cfg(test)]
    fn free<T: HeapObject>(&mut self, h: Gc<T>) -> Result<T, StaleHandle> {
        let obj = T::arena_mut(self).remove(h)?;
        self.account_free(object_bytes(&obj));
        Ok(obj)
    }
}

/// The number of strings a new heap holds: the collector's names.
#[cfg(test)]
pub(crate) const FIXED_STRINGS: usize = 2;

/// The bytes a new heap holds: the collector's names.
#[cfg(test)]
pub(crate) fn fixed_bytes() -> usize {
    2 * size_of::<LuaString>() + b"__mode".len() + b"__gc".len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_strings_are_equal_by_content_and_hash_on_demand() {
        let mut heap = Heap::new(HeapConfig::default());
        let bytes = [b'y'; MAX_SHORT_LEN + 1];
        let a = heap.new_string(&bytes);
        let b = heap.new_string(&bytes);
        assert_ne!(a, b, "long strings are not interned");
        assert!(heap.str_eq(a, b).unwrap());
        // Equality did not need the hash; the hash still matches the eager one.
        assert_eq!(
            heap.get(a).unwrap().hash(),
            hash_bytes(&bytes, heap.string_seed)
        );
        let c = heap.new_string(&[b'z'; MAX_SHORT_LEN + 1]);
        assert!(!heap.str_eq(a, c).unwrap());
    }
    use alloc::boxed::Box;
    use alloc::vec;

    impl Payload for i64 {}
    impl Payload for u64 {}
    impl Payload for u8 {}
    impl Payload for () {}

    #[test]
    fn alloc_and_access_every_kind() {
        let mut heap = Heap::default();
        let s = heap.new_string(b"hi\0there");
        let t = heap.alloc(Table::default());
        let f = LuaFunction::alloc_for_tests(&mut heap);
        let r = heap.alloc(RustFunction::default());
        let u = heap.alloc(Userdata::default());
        let th = heap.alloc(Thread::default());
        assert_eq!(heap.get(s).unwrap().as_bytes(), b"hi\0there");
        assert!(heap.get(t).is_ok());
        assert!(heap.get(f).is_ok());
        assert!(heap.get(r).is_ok());
        assert!(heap.get(u).is_ok());
        heap.get_mut(th).unwrap().stack.push(Value::Integer(7));
        assert!(matches!(
            heap.get(th).unwrap().stack[..],
            [Value::Integer(7)]
        ));
    }

    #[test]
    fn userdata_user_values() {
        let mut heap = Heap::default();
        let s = heap.new_string(b"hi");
        let u = heap.alloc(Userdata {
            user_values: Box::new([Value::Integer(1), Value::Nil]),
            ..Userdata::default()
        });
        // Values are 1-based; `n` past the count is `None` (`LUA_TNONE`).
        assert!(matches!(
            heap.user_value(u, 1).unwrap(),
            Some(Value::Integer(1))
        ));
        assert!(matches!(heap.user_value(u, 2).unwrap(), Some(Value::Nil)));
        assert!(heap.user_value(u, 3).unwrap().is_none());
        assert!(heap.user_value(u, 0).unwrap().is_none());
        // `set_user_value` succeeds only within the count.
        assert!(heap.set_user_value(u, 1, Value::String(s)).unwrap());
        assert!(matches!(
            heap.user_value(u, 1).unwrap(),
            Some(Value::String(_))
        ));
        assert!(!heap.set_user_value(u, 3, Value::Integer(9)).unwrap());
        assert!(!heap.set_user_value(u, 0, Value::Integer(9)).unwrap());
        // A stale handle errors on both reads and writes.
        heap.free(u).unwrap();
        assert_eq!(heap.user_value(u, 1).err(), Some(StaleHandle));
        assert_eq!(
            heap.set_user_value(u, 1, Value::Nil).err(),
            Some(StaleHandle)
        );
    }

    #[test]
    fn userdata_payload_downcasts() {
        let mut heap = Heap::default();
        let u = heap.alloc(Userdata {
            payload: Some(Box::new(42i64)),
            ..Userdata::default()
        });
        assert_eq!(heap.userdata_payload::<i64>(u).unwrap(), Some(&42));
        assert_eq!(heap.userdata_payload::<u8>(u).unwrap(), None);
        assert_eq!(
            heap.userdata_payload_mut(u, |p: &mut i64| {
                *p = 7;
                "done"
            })
            .unwrap(),
            Some("done")
        );
        assert_eq!(heap.userdata_payload::<i64>(u).unwrap(), Some(&7));
        // A payload of another type is not handed to the closure.
        assert_eq!(
            heap.userdata_payload_mut(u, |_: &mut u8| unreachable!())
                .unwrap(),
            None
        );
        let empty = heap.alloc(Userdata::default());
        assert_eq!(heap.userdata_payload::<i64>(empty).unwrap(), None);
        assert_eq!(
            heap.userdata_payload_mut(empty, |_: &mut i64| unreachable!())
                .unwrap(),
            None
        );
        heap.free(u).unwrap();
        assert_eq!(heap.userdata_payload::<i64>(u).err(), Some(StaleHandle));
    }

    /// A payload that owns a buffer and records when it is dropped.
    struct Buffer {
        data: Vec<u8>,
        dropped: alloc::rc::Rc<core::cell::Cell<bool>>,
    }

    impl Payload for Buffer {
        fn heap_bytes(&self) -> usize {
            size_of::<Self>() + self.data.capacity()
        }
    }

    impl Drop for Buffer {
        fn drop(&mut self) {
            self.dropped.set(true);
        }
    }

    #[test]
    fn userdata_payload_growth_is_counted_and_payload_dropped() {
        let mut heap = Heap::default();
        let dropped = alloc::rc::Rc::new(core::cell::Cell::new(false));
        let u = heap.alloc(Userdata {
            payload: Some(Box::new(Buffer {
                data: Vec::new(),
                dropped: dropped.clone(),
            })),
            ..Userdata::default()
        });
        assert_eq!(heap.total_bytes(), heap.recount_bytes());
        // The buffer grows inside the closure: the heap counts it.
        heap.userdata_payload_mut(u, |b: &mut Buffer| b.data.extend_from_slice(&[0; 1000]))
            .unwrap()
            .unwrap();
        assert_eq!(heap.total_bytes(), heap.recount_bytes());
        // And shrinks again.
        heap.userdata_payload_mut(u, |b: &mut Buffer| b.data = Vec::new())
            .unwrap()
            .unwrap();
        assert_eq!(heap.total_bytes(), heap.recount_bytes());
        assert!(!dropped.get());
        heap.free(u).unwrap();
        assert!(dropped.get());
        assert_eq!(heap.total_bytes(), heap.recount_bytes());
    }

    #[test]
    fn tracer_marks_userdata_user_values() {
        let mut heap = Heap::default();
        let s = heap.new_string(b"x");
        let t = heap.alloc(Table::default());
        let u = heap.alloc(Userdata {
            metatable: Some(t),
            user_values: Box::new([Value::Integer(0), Value::String(s)]),
            payload: Some(Box::new(())),
        });
        let mut tracer = Tracer::new();
        heap.get(u).unwrap().trace(&mut tracer);
        assert_eq!(tracer.pop(), Some(GcRef::String(s)));
        assert_eq!(tracer.pop(), Some(GcRef::Table(t)));
        assert!(tracer.is_empty());
    }

    #[test]
    fn userdata_bytes_count_user_values_and_payload() {
        let mut heap = Heap::default();
        let base = heap.total_bytes();
        let empty = heap.alloc(Userdata::default());
        let empty_bytes = size_of::<Userdata>();
        assert_eq!(heap.total_bytes(), base + empty_bytes);
        let payload_bytes = 8;
        let u = heap.alloc(Userdata {
            user_values: Box::new([Value::Nil; 3]),
            payload: Some(Box::new(0u64)),
            ..Userdata::default()
        });
        assert_eq!(
            heap.total_bytes(),
            base + empty_bytes + size_of::<Userdata>() + 3 * size_of::<Value>() + payload_bytes
        );
        heap.free(empty).unwrap();
        heap.free(u).unwrap();
        assert_eq!(heap.total_bytes(), base);
    }

    #[test]
    fn stale_handle_is_an_error() {
        let mut heap = Heap::default();
        let old = heap.alloc(Table::default());
        heap.free(old).unwrap();
        let new = heap.alloc(Table::default());
        assert_eq!(new.index(), old.index());
        assert_eq!(heap.get(old).err(), Some(StaleHandle));
        assert_eq!(heap.tables.get_mut(old).err(), Some(StaleHandle));
        assert_eq!(heap.free(old).err(), Some(StaleHandle));
        assert!(!heap.contains(old));
        assert!(heap.contains(new));
    }

    #[test]
    fn handles_of_different_kinds_do_not_alias() {
        let mut heap = Heap::default();
        let t = heap.alloc(Table::default());
        let th = heap.alloc(Thread::default());
        // Same slot index in different arenas.
        assert_eq!(t.index(), th.index());
        heap.free(t).unwrap();
        assert!(heap.contains(th));
    }

    #[test]
    fn a_new_heap_holds_only_the_collector_names() {
        let heap = Heap::default();
        assert_eq!(heap.strings.len(), FIXED_STRINGS);
        assert_eq!(heap.interned.len(), FIXED_STRINGS);
        assert_eq!(heap.total_bytes(), fixed_bytes());
        // As in `lua_newstate`, the debt starts at 0, so the first safe
        // point collects.
        assert!(heap.should_collect());
        let mode = heap.gc.mode_name.unwrap();
        assert_eq!(heap.get(mode).unwrap().as_bytes(), b"__mode");
        let gc = heap.gc.gc_name.unwrap();
        assert_eq!(heap.get(gc).unwrap().as_bytes(), b"__gc");
    }

    #[test]
    fn byte_accounting() {
        let mut heap = Heap::default();
        let base = fixed_bytes();
        assert_eq!(heap.total_bytes(), base);
        let s = heap.new_string(b"0123456789");
        let after_string = base + size_of::<LuaString>() + 10;
        assert_eq!(heap.total_bytes(), after_string);
        let th = heap.alloc(Thread::from_inner(crate::value::ThreadInner {
            stack: Vec::with_capacity(4),
            ..crate::value::ThreadInner::default()
        }));
        let thread_bytes = size_of::<Thread>() + 4 * size_of::<Value>();
        assert_eq!(heap.total_bytes(), after_string + thread_bytes);
        heap.free(s).unwrap();
        assert_eq!(heap.total_bytes(), base + thread_bytes);
        heap.free(th).unwrap();
        assert_eq!(heap.total_bytes(), base);
    }

    #[test]
    fn configured_seed_is_used() {
        let heap = Heap::new(HeapConfig { seed: Some(42) });
        assert_eq!(heap.seed(), 42);
    }

    #[cfg(feature = "std")]
    #[test]
    fn default_seed_is_random() {
        // RandomState keys differ per instance, so two heaps get different seeds.
        let seeds: Vec<u64> = (0..4).map(|_| Heap::default().seed()).collect();
        assert!(seeds.windows(2).any(|w| w[0] != w[1]), "{seeds:?}");
    }

    #[test]
    fn tracer_marks_thread_stack() {
        let mut heap = Heap::default();
        let s = heap.new_string(b"x");
        let t = heap.alloc(Table::default());
        let thread = Thread::from_inner(crate::value::ThreadInner {
            stack: vec![
                Value::Nil,
                Value::String(s),
                Value::Integer(1),
                Value::Table(t),
                Value::Boolean(true),
            ],
            top: 5,
            ..crate::value::ThreadInner::default()
        });
        let mut tracer = Tracer::new();
        thread.trace(&mut tracer);
        assert_eq!(tracer.pop(), Some(GcRef::Table(t)));
        assert_eq!(tracer.pop(), Some(GcRef::String(s)));
        assert!(tracer.is_empty());
    }

    #[test]
    fn tracer_mark_kinds() {
        let mut heap = Heap::default();
        let th = heap.alloc(Thread::default());
        let u = heap.alloc(Userdata::default());
        let mut tracer = Tracer::new();
        tracer.mark(th);
        tracer.mark_ref(GcRef::Userdata(u));
        assert_eq!(tracer.pop(), Some(GcRef::Userdata(u)));
        assert_eq!(tracer.pop(), Some(GcRef::Thread(th)));
        assert_eq!(tracer.pop(), None);
    }

    #[test]
    fn leaf_objects_trace_nothing() {
        let mut tracer = Tracer::new();
        LuaString::new(b"s", 0).trace(&mut tracer);
        Table::default().trace(&mut tracer);
        RustFunction::default().trace(&mut tracer);
        Userdata::default().trace(&mut tracer);
        assert!(tracer.is_empty());
    }

    #[test]
    fn short_strings_are_interned() {
        let mut heap = Heap::default();
        let a = heap.new_string(b"abc");
        let b = heap.new_string(b"abc");
        assert_eq!(a, b);
        assert_eq!(heap.strings.len(), FIXED_STRINGS + 1);
        assert_ne!(heap.new_string(b"abd"), a);
        let max = [b'm'; MAX_SHORT_LEN];
        assert_eq!(heap.new_string(&max), heap.new_string(&max));
        // The empty string and strings with zeros or invalid UTF-8 too.
        assert_eq!(heap.new_string(b""), heap.new_string(b""));
        assert_eq!(heap.new_string(b"\0\xff"), heap.new_string(b"\0\xff"));
        assert_ne!(heap.new_string(b"\0"), heap.new_string(b""));
    }

    #[test]
    fn long_strings_are_not_interned() {
        let mut heap = Heap::default();
        let bytes = [b'l'; MAX_SHORT_LEN + 1];
        let a = heap.new_string(&bytes);
        let b = heap.new_string(&bytes);
        assert_ne!(a, b);
        assert_eq!(heap.get(a).unwrap().kind(), StringKind::Long);
        assert_eq!(heap.interned.len(), FIXED_STRINGS);
    }

    #[test]
    fn string_hashes_use_the_heap_seed() {
        let hash = |seed| {
            let mut heap = Heap::new(HeapConfig { seed: Some(seed) });
            let s = heap.new_string(b"hello");
            heap.get(s).unwrap().hash()
        };
        assert_eq!(hash(1), hash(1));
        assert_ne!(hash(1), hash(2));
        // The high half of the seed matters as well.
        assert_ne!(hash(1), hash(1 | (1 << 40)));
        assert_eq!(hash(7), hash_bytes(b"hello", 7));
    }

    #[test]
    fn interning_survives_growth() {
        let mut heap = Heap::default();
        let handles: Vec<_> = (0..500)
            .map(|i| heap.new_string(alloc::format!("k{i}").as_bytes()))
            .collect();
        for (i, &h) in handles.iter().enumerate() {
            assert_eq!(heap.new_string(alloc::format!("k{i}").as_bytes()), h);
        }
        assert_eq!(heap.strings.len(), FIXED_STRINGS + 500);
    }

    #[test]
    fn str_eq_by_kind() {
        let mut heap = Heap::default();
        let a = heap.new_string(b"short");
        let b = heap.new_string(b"short");
        let c = heap.new_string(b"other");
        assert_eq!(heap.str_eq(a, b), Ok(true));
        assert_eq!(heap.str_eq(a, c), Ok(false));

        let long = [b'x'; 100];
        let mut long2 = long;
        long2[99] = b'y';
        let la = heap.new_string(&long);
        let lb = heap.new_string(&long);
        let lc = heap.new_string(&long2);
        let ld = heap.new_string(&long[..99]);
        assert_eq!(heap.str_eq(la, lb), Ok(true));
        assert_eq!(heap.str_eq(la, la), Ok(true));
        assert_eq!(heap.str_eq(la, lc), Ok(false));
        assert_eq!(heap.str_eq(la, ld), Ok(false));
        assert_eq!(heap.str_eq(la, a), Ok(false));
    }

    #[test]
    fn str_eq_rejects_stale_handles() {
        let mut heap = Heap::default();
        let a = heap.new_string(b"a");
        let long = heap.new_string(&[b'z'; 50]);
        heap.interned.retain(|h| h != a);
        heap.free(a).unwrap();
        assert_eq!(heap.str_eq(a, a), Err(StaleHandle));
        assert_eq!(heap.str_eq(long, a), Err(StaleHandle));
        // A new "a" is a different object with a different handle.
        let a2 = heap.new_string(b"a");
        assert_ne!(a2, a);
        assert_eq!(heap.str_eq(a2, a2), Ok(true));
    }

    #[test]
    fn raw_equality() {
        let mut heap = Heap::default();
        let s1 = Value::String(heap.new_string(&[b'q'; 60]));
        let s2 = Value::String(heap.new_string(&[b'q'; 60]));
        let t1 = Value::Table(heap.alloc(Table::default()));
        let t2 = Value::Table(heap.alloc(Table::default()));
        let eq = |a, b| heap.raw_equal(a, b).unwrap();
        assert!(eq(Value::Nil, Value::Nil));
        assert!(eq(Value::Boolean(true), Value::Boolean(true)));
        assert!(!eq(Value::Boolean(true), Value::Boolean(false)));
        assert!(eq(Value::Integer(1), Value::Float(1.0)));
        assert!(eq(Value::Float(1.0), Value::Integer(1)));
        assert!(!eq(
            Value::Integer((1 << 53) + 1),
            Value::Float(9_007_199_254_740_992.0)
        ));
        assert!(!eq(Value::Float(f64::NAN), Value::Float(f64::NAN)));
        assert!(eq(Value::Float(0.0), Value::Float(-0.0)));
        assert!(eq(s1, s2));
        assert!(eq(t1, t1));
        assert!(!eq(t1, t2));
        assert!(!eq(Value::Nil, Value::Boolean(false)));
        assert!(!eq(Value::Integer(0), Value::Boolean(false)));
        assert!(!eq(s1, t1));
    }

    #[test]
    fn arena_len_covers_every_sweep_arena() {
        let heap = Heap::default();
        assert!(heap.arena_len(0) > 0, "the collector names are strings");
        for index in 1..8 {
            assert_eq!(heap.arena_len(index), 0);
        }
        assert_eq!(heap.arena_len(8), 0);
    }

    #[test]
    fn switching_a_thread_with_itself() {
        let mut heap = Heap::default();
        let thread = heap.alloc(Thread::default());
        let mut running = Thread::default();
        assert!(heap.switch_thread(thread, thread, &mut running).is_ok());
        heap.free(thread).unwrap();
        assert_eq!(
            heap.switch_thread(thread, thread, &mut running).err(),
            Some(StaleHandle)
        );
    }

    #[test]
    fn thread_switches_adjust_the_running_thread_bytes() {
        let mut heap = Heap::default();
        let from = heap.alloc(Thread::default());
        let to = heap.alloc(Thread::default());
        let mut running = Thread::default();
        // The running thread's buffers shrank since the last safe point.
        heap.running_thread_bytes = 1000;
        heap.switch_thread(from, to, &mut running).unwrap();
        assert_eq!(heap.running_thread_bytes, running.extra_bytes);

        // The same for a resume, which also moves the arguments.
        let from = heap.alloc(Thread::default());
        let to = heap.alloc(Thread::default());
        heap.running_thread_bytes = 2000;
        heap.switch_thread_and_move_args(from, to, &mut running, 0, 0, crate::vm::LUAI_MAXSTACK)
            .unwrap();
        // The argument move may grow the stack; the next safe point counts it.
        heap.sync_running_thread(&running);
        assert_eq!(heap.running_thread_bytes, running.extra_bytes);
    }

    #[test]
    fn out_of_range_upvalues_are_not_set() {
        let mut heap = Heap::default();
        let function = heap.alloc(RustFunction::default());
        assert!(!heap.set_rust_upvalue(function, 0, Value::Nil).unwrap());
        assert!(!heap.set_rust_upvalue(function, 1, Value::Nil).unwrap());

        let closure = LuaFunction::alloc_for_tests(&mut heap);
        let upvalue = heap.alloc(Upvalue::Closed(Value::Nil));
        assert!(!heap.join_upvalue(closure, 0, upvalue).unwrap());
        assert!(!heap.join_upvalue(closure, 1, upvalue).unwrap());
    }
}
