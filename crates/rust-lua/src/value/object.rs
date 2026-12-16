//! Heap object types other than strings and tables: function prototypes,
//! closures, upvalues, Rust functions, userdata and threads.
//!
//! When a type gets fields that hold values or handles, its [`Trace`] impl
//! must mark them.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::any::Any;
use core::fmt;
use core::mem::size_of_val;

use super::{LuaString, Value};
use crate::compile::Proto;
use crate::heap::{Gc, Trace, Tracer};
use crate::vm::{LUA_MINSTACK, LuaError, State, Status};

/// A loaded function prototype: a compiled [`Proto`] whose constants are
/// values of the heap (`Proto` as a collectable object in `lobject.h`).
///
/// It is a heap object of its own so that the collector marks the constants
/// of a prototype once, however many closures share it. The data is behind
/// an [`Rc`], so the interpreter can hold on to the code of a running
/// function without borrowing the heap.
#[derive(Debug)]
pub(crate) struct LuaProto {
    pub(crate) data: Rc<ProtoData>,
}

/// The handle and hash of a constant short string for fast table access.
pub(crate) type ConstHash = Option<(Gc<LuaString>, u32)>;

/// The contents of a [`LuaProto`].
#[derive(Debug)]
pub(crate) struct ProtoData {
    /// The constants (`k`), strings interned in the heap.
    pub(crate) constants: Box<[Value]>,
    /// The handle and hash of each constant that is a short string, `None` for every
    /// other constant: table accesses with a constant short-string key
    /// (`OP_GETFIELD`, `OP_SETFIELD`, `OP_GETTABUP`, `OP_SETTABUP`,
    /// `OP_SELF`) probe with it and compare handles only (#80).
    pub(crate) const_hashes: Box<[ConstHash]>,
    /// The loaded nested prototypes (`p`).
    pub(crate) protos: Box<[Gc<LuaProto>]>,
    /// The compiled prototype. Its `protos` are empty: the nested
    /// prototypes are loaded into [`protos`](Self::protos).
    pub(crate) proto: Proto,
    /// Per-prototype hotness counters and cached loop kernels (opt-in `jit`
    /// loop tier). Holds no GC handles or [`Value`]s, so [`LuaProto::trace`]
    /// needs no extra marking; any heap-allocated cache buffers are counted in
    /// [`heap_bytes`](Self::heap_bytes).
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    pub(crate) hotloops: crate::vm::hotloop::ProtoLoopCache,
}

impl ProtoData {
    /// Creates a [`ProtoData`] with an empty hot-loop cache when `jit` is enabled.
    pub(crate) fn new(
        proto: Proto,
        constants: Box<[Value]>,
        const_hashes: Box<[ConstHash]>,
        protos: Box<[Gc<LuaProto>]>,
    ) -> Self {
        Self {
            constants,
            const_hashes,
            protos,
            proto,
            #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
            hotloops: crate::vm::hotloop::ProtoLoopCache::new(),
        }
    }

    /// Bytes owned outside the heap slot, for the heap's accounting.
    pub(crate) fn heap_bytes(&self) -> usize {
        let p = &self.proto;
        #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
        let hotloop_bytes = self.hotloops.heap_bytes();
        #[cfg(not(all(feature = "jit", not(feature = "opcode-stats"))))]
        let hotloop_bytes = 0;
        size_of::<Self>()
            + p.code.capacity() * size_of::<u32>()
            + p.lineinfo.capacity()
            + p.abslineinfo.capacity() * size_of::<crate::compile::proto::AbsLineInfo>()
            + p.upvalues.capacity() * size_of::<crate::compile::proto::UpvalDesc>()
            + p.locvars.capacity() * size_of::<crate::compile::proto::LocVar>()
            + self.constants.len() * size_of::<Value>()
            + self.const_hashes.len() * size_of::<ConstHash>()
            + self.protos.len() * size_of::<Gc<LuaProto>>()
            + hotloop_bytes
    }
}

impl Trace for LuaProto {
    fn trace(&self, tracer: &mut Tracer) {
        for &k in &self.data.constants {
            tracer.mark_value(k);
        }
        for &p in &self.data.protos {
            tracer.mark(p);
        }
    }
}

/// Upvalues of a Lua function, stored inline for 0, 1 or 2 upvalues to eliminate
/// heap allocations for closures.
#[derive(Debug, Clone)]
pub(crate) enum Upvals {
    Inline0,
    Inline1([Gc<Upvalue>; 1]),
    Inline2([Gc<Upvalue>; 2]),
    Heap(Box<[Gc<Upvalue>]>),
}

impl Upvals {
    #[inline]
    pub(crate) fn as_slice(&self) -> &[Gc<Upvalue>] {
        match self {
            Self::Inline0 => &[],
            Self::Inline1(a) => a,
            Self::Inline2(a) => a,
            Self::Heap(b) => b,
        }
    }

    #[inline]
    pub(crate) fn as_mut_slice(&mut self) -> &mut [Gc<Upvalue>] {
        match self {
            Self::Inline0 => &mut [],
            Self::Inline1(a) => a,
            Self::Inline2(a) => a,
            Self::Heap(b) => b,
        }
    }

    #[inline]
    pub(crate) fn heap_bytes(&self) -> usize {
        match self {
            Self::Inline0 | Self::Inline1(_) | Self::Inline2(_) => 0,
            Self::Heap(b) => b.len() * core::mem::size_of::<Gc<Upvalue>>(),
        }
    }

    #[inline(always)]
    pub(crate) fn first_two(&self) -> (Option<Gc<Upvalue>>, Option<Gc<Upvalue>>) {
        match self {
            Self::Inline0 => (None, None),
            Self::Inline1([u0]) => (Some(*u0), None),
            Self::Inline2([u0, u1]) => (Some(*u0), Some(*u1)),
            Self::Heap(b) => (b.first().copied(), b.get(1).copied()),
        }
    }
}

impl core::ops::Deref for Upvals {
    type Target = [Gc<Upvalue>];
    #[inline]
    fn deref(&self) -> &[Gc<Upvalue>] {
        self.as_slice()
    }
}

impl core::ops::DerefMut for Upvals {
    #[inline]
    fn deref_mut(&mut self) -> &mut [Gc<Upvalue>] {
        self.as_mut_slice()
    }
}

impl From<Vec<Gc<Upvalue>>> for Upvals {
    #[inline]
    fn from(mut v: Vec<Gc<Upvalue>>) -> Self {
        match v.len() {
            0 => Self::Inline0,
            1 => Self::Inline1([v.pop().unwrap()]),
            2 => {
                let uv1 = v.pop().unwrap();
                let uv0 = v.pop().unwrap();
                Self::Inline2([uv0, uv1])
            }
            _ => Self::Heap(v.into_boxed_slice()),
        }
    }
}

impl From<Box<[Gc<Upvalue>]>> for Upvals {
    #[inline]
    fn from(b: Box<[Gc<Upvalue>]>) -> Self {
        match b.len() {
            0 => Self::Inline0,
            1 => Self::Inline1([b[0]]),
            2 => Self::Inline2([b[0], b[1]]),
            _ => Self::Heap(b),
        }
    }
}

/// A Lua function: a prototype and its upvalues (`LClosure`).
#[derive(Debug)]
pub(crate) struct LuaFunction {
    /// The prototype, for the collector.
    pub(crate) proto: Gc<LuaProto>,
    /// The prototype's data (the same as `proto`'s), for the interpreter.
    pub(crate) data: Rc<ProtoData>,
    /// The upvalues (`upvals`), shared with other closures.
    pub(crate) upvals: Upvals,
}

impl Trace for LuaFunction {
    #[inline]
    fn trace(&self, tracer: &mut Tracer) {
        tracer.mark(self.proto);
        match &self.upvals {
            Upvals::Inline0 => {}
            Upvals::Inline1([uv]) => tracer.mark(*uv),
            Upvals::Inline2([uv0, uv1]) => {
                tracer.mark(*uv0);
                tracer.mark(*uv1);
            }
            Upvals::Heap(b) => {
                for &uv in b.iter() {
                    tracer.mark(uv);
                }
            }
        }
    }
}

/// An upvalue (`UpVal`): a variable of an enclosing function that a closure
/// uses. While the variable's scope is active the upvalue is *open* and the
/// value lives in a stack slot of the thread; when the scope ends, the value
/// moves into the upvalue, which is then *closed*. All closures that capture
/// the same variable share the upvalue.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Upvalue {
    /// The variable is the stack slot `index` of `thread`.
    Open { thread: Gc<Thread>, index: usize },
    /// The variable's scope has ended; this is its value.
    Closed(Value),
}

impl Trace for Upvalue {
    fn trace(&self, tracer: &mut Tracer) {
        match *self {
            // The value is on the thread's stack, which the thread marks.
            Upvalue::Open { thread, .. } => tracer.mark(thread),
            Upvalue::Closed(value) => tracer.mark_value(value),
        }
    }
}

/// The signature of a function implemented in Rust (`lua_CFunction`).
///
/// The arguments are on the stack, from the function's slot plus one up to
/// the top ([`State::arg`], [`State::arg_count`]). The function pushes its
/// results ([`State::push`]) and returns how many there are; they are the
/// topmost values of the stack.
pub(crate) type RustFn = fn(&mut State) -> Result<usize, LuaError>;

/// The body of a [`RustFunction`] created by the embedding API: a Rust
/// closure with its own captured state, which reads its arguments from and
/// pushes its results onto the stack like a [`RustFn`].
pub(crate) type RustClosure = Rc<dyn Fn(&mut State) -> Result<usize, LuaError>>;

/// Upvalues of a Rust function. Most Rust functions (and `coroutine.wrap` functions)
/// have 0 or 1 upvalues, stored inline without a secondary heap allocation.
#[derive(Debug, Clone)]
pub(crate) enum RustUpvals {
    Inline0,
    Inline1([Value; 1]),
    Heap(Box<[Value]>),
}

impl RustUpvals {
    #[inline]
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Inline0 => 0,
            Self::Inline1(_) => 1,
            Self::Heap(s) => s.len(),
        }
    }

    #[allow(dead_code)]
    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub(crate) fn get(&self, i: usize) -> Option<&Value> {
        match self {
            Self::Inline0 => None,
            Self::Inline1([v]) => (i == 0).then_some(v),
            Self::Heap(s) => s.get(i),
        }
    }

    #[inline]
    #[cfg_attr(
        not(any(feature = "lib-debug", feature = "lib-string")),
        allow(dead_code)
    )]
    pub(crate) fn get_mut(&mut self, i: usize) -> Option<&mut Value> {
        match self {
            Self::Inline0 => None,
            Self::Inline1([v]) => (i == 0).then_some(v),
            Self::Heap(s) => s.get_mut(i),
        }
    }

    #[inline]
    pub(crate) fn as_slice(&self) -> &[Value] {
        match self {
            Self::Inline0 => &[],
            Self::Inline1(v) => v,
            Self::Heap(s) => s,
        }
    }

    #[inline]
    pub(crate) fn heap_bytes(&self) -> usize {
        match self {
            Self::Heap(s) => s.len() * core::mem::size_of::<Value>(),
            _ => 0,
        }
    }
}

impl core::ops::Index<usize> for RustUpvals {
    type Output = Value;
    #[inline]
    fn index(&self, i: usize) -> &Value {
        self.get(i).expect("index out of bounds")
    }
}

impl From<Box<[Value]>> for RustUpvals {
    fn from(s: Box<[Value]>) -> Self {
        match s.len() {
            0 => Self::Inline0,
            1 => Self::Inline1([s[0]]),
            _ => Self::Heap(s),
        }
    }
}

/// A built-in Rust function that `OP_CALL` may run in place, without leaving
/// the fast interpreter or pushing a call frame (#149, LuaJIT's fast
/// functions): only for leaf functions that do not allocate, call Lua or
/// yield, and only in their common case; anything else takes the general
/// call, which reports errors as before. `pcall` and `xpcall` are the
/// exception: the threaded interpreter pushes their frames itself (#159).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FastFn {
    /// An ordinary Rust function.
    None,
    /// `type`.
    Type,
    /// `rawequal`.
    RawEqual,
    /// `rawlen`.
    RawLen,
    /// `rawget`.
    RawGet,
    /// `setmetatable` on a table without a metatable.
    SetMetatable,
    /// `pcall` of a Lua function, which the threaded interpreter runs as
    /// frames of its own (#159): not a leaf, so `call_fast` leaves it to
    /// the general call.
    PCall,
    /// `xpcall` of a Lua function (#159), like [`PCall`](Self::PCall).
    XPCall,
    /// `coroutine.yield` inside a coroutine, which the threaded interpreter
    /// raises itself (#161): not a leaf, so `call_fast` leaves it to the
    /// general call.
    #[cfg(feature = "lib-coroutine")]
    Yield,
    /// `coroutine.resume` (`luaB_coresume`, #162): bails from `op_call` to
    /// `FastExit::RustCall`, where `execute_from` takes the flat switch path.
    #[cfg(feature = "lib-coroutine")]
    CoResume,
    /// `coroutine.create` (`luaB_cocreate`, #151): allocates a thread in
    /// place when no collector step is due and the memory limit has room.
    #[cfg(feature = "lib-coroutine")]
    CoCreate,
    /// `coroutine.wrap` (`luaB_cowrap`, #151): allocates a thread and its
    /// wrapper closure in place under the same conditions as [`CoCreate`](Self::CoCreate).
    #[cfg(feature = "lib-coroutine")]
    CoWrap,
    /// `math.sqrt`.
    #[cfg(feature = "lib-math")]
    Sqrt,
    /// `math.abs`.
    #[cfg(feature = "lib-math")]
    Abs,
    /// `math.floor`.
    #[cfg(feature = "lib-math")]
    Floor,
    /// `math.ceil`.
    #[cfg(feature = "lib-math")]
    Ceil,
}

/// A function implemented in Rust, with upvalues (`CClosure`; a function
/// without upvalues plays the role of a light C function).
pub(crate) struct RustFunction {
    pub(crate) func: RustFn,
    /// Values the function can read with [`State::rust_upvalue`].
    pub(crate) upvalues: RustUpvals,
    /// The body of a function registered by the embedding API (#9), which
    /// replaces [`func`](Self::func) when present. Values the closure
    /// captures keep themselves alive through the API's root registry, so
    /// [`Trace`] does not mark them.
    pub(crate) closure: Option<RustClosure>,
}

impl RustFunction {
    /// A Rust function without upvalues.
    pub(crate) fn new(func: RustFn) -> Self {
        RustFunction {
            func,
            upvalues: RustUpvals::Inline0,
            closure: None,
        }
    }
}

impl fmt::Debug for RustFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RustFunction")
            .field("func", &self.func)
            .field("upvalues", &self.upvalues)
            .field("closure", &self.closure.is_some())
            .finish()
    }
}

#[cfg(test)]
impl Default for RustFunction {
    /// A function that returns no results, for tests of the heap.
    fn default() -> Self {
        RustFunction::new(|_| Ok(0))
    }
}

impl Trace for RustFunction {
    fn trace(&self, tracer: &mut Tracer) {
        for &value in self.upvalues.as_slice() {
            tracer.mark_value(value);
        }
    }
}

/// The payload of a userdata (`lua_newuserdatauv`'s memory block): opaque
/// Rust data that a userdata carries, which no Lua operation can read. The
/// payload holds no Lua values, so it needs no tracing and no write
/// barriers. Every `'static` type can be one (`impl Payload for T {}`);
/// [`Heap::userdata_payload`](crate::heap::Heap::userdata_payload) borrows
/// it back as its concrete type.
pub(crate) trait Payload: AsAny {
    /// Bytes the payload occupies, for the heap's accounting: the value in
    /// its box plus any buffers it owns. The default counts only the value
    /// itself; a payload that owns buffers overrides it. It may change when
    /// the payload is changed through
    /// [`Heap::userdata_payload_mut`](crate::heap::Heap::userdata_payload_mut),
    /// which counts the difference.
    fn heap_bytes(&self) -> usize {
        size_of_val(self)
    }
}

/// The conversion of a payload to [`Any`] for downcasting, implemented for
/// every `'static` type. It exists because trait upcasting (`&dyn Payload`
/// to `&dyn Any`) needs Rust 1.86 and the MSRV is 1.85.
pub(crate) trait AsAny: Any {
    /// `self` as `&dyn Any`, with the type id of the concrete type.
    fn as_any(&self) -> &dyn Any;
    /// `self` as `&mut dyn Any`.
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

impl<T: Any> AsAny for T {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

impl dyn Payload {
    /// The payload as a `T`, or `None` if it is another type. Called on the
    /// trait object (not on its `Box`, which is `Any` itself), so the type
    /// check is against the concrete payload type.
    pub(crate) fn downcast_ref<T: Payload>(&self) -> Option<&T> {
        self.as_any().downcast_ref()
    }

    /// The payload as a `T` mutably, as [`downcast_ref`](Self::downcast_ref).
    pub(crate) fn downcast_mut<T: Payload>(&mut self) -> Option<&mut T> {
        self.as_any_mut().downcast_mut()
    }
}

/// A userdata object (`Udata`): a metatable, user values and a Rust payload
/// (`lua_newuserdatauv`).
#[derive(Default)]
pub(crate) struct Userdata {
    pub(crate) metatable: Option<Gc<crate::table::Table>>,
    /// The user values (`Udata::uvalue`), from 1. Empty when the userdata
    /// was created without any.
    pub(crate) user_values: Box<[Value]>,
    /// The payload, if the userdata was created with one.
    pub(crate) payload: Option<Box<dyn Payload>>,
}

impl fmt::Debug for Userdata {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Userdata")
            .field("metatable", &self.metatable)
            .field("user_values", &self.user_values)
            .field(
                "payload",
                &self
                    .payload
                    .as_ref()
                    .map(|payload| alloc::format!("<{} bytes>", payload.heap_bytes())),
            )
            .finish()
    }
}

impl Userdata {
    /// Bytes the userdata owns outside its arena slot, for the heap's
    /// accounting: the user values and the payload.
    pub(crate) fn heap_bytes(&self) -> usize {
        self.user_values.len() * size_of::<Value>()
            + self
                .payload
                .as_ref()
                .map_or(0, |payload| payload.heap_bytes())
    }
}

impl Trace for Userdata {
    fn trace(&self, tracer: &mut Tracer) {
        if let Some(mt) = self.metatable {
            tracer.mark(mt);
        }
        for &value in &self.user_values {
            tracer.mark_value(value);
        }
    }
}

/// Call status flags of a [`CallInfo`] (the `CIST_*` bits of `lstate.h`).
/// The `__call` count is used by #36, `CLSRET`/`TBC` by #38 and `YPCALL`
/// by `pcall_k`.
#[allow(dead_code)]
pub(crate) mod cist {
    /// Mask of the count of `__call` metamethods in a chain (`CIST_CCMT`).
    pub(crate) const CCMT: u16 = 0xf;
    /// One `__call` metamethod in the count.
    pub(crate) const CCMT_ONE: u16 = 1;
    /// The function is a Rust function (`CIST_C`).
    pub(crate) const C: u16 = 1 << 4;
    /// The frame started a new run of the interpreter loop (`CIST_FRESH`):
    /// returning from it returns from `execute`.
    pub(crate) const FRESH: u16 = 1 << 5;
    /// The function is closing to-be-closed variables while returning
    /// (`CIST_CLSRET`, #38).
    pub(crate) const CLSRET: u16 = 1 << 6;
    /// The function has to-be-closed variables (`CIST_TBC`, #38).
    pub(crate) const TBC: u16 = 1 << 7;
    /// The function was called by a tail call (`CIST_TAIL`).
    pub(crate) const TAIL: u16 = 1 << 8;
    /// The Rust function is running a protected call with a continuation
    /// (`CIST_YPCALL`): after a yield, an error is recovered here.
    pub(crate) const YPCALL: u16 = 1 << 9;
    /// The frame is running a finalizer call (`CIST_FIN`, #42): call
    /// errors and tracebacks name it `metamethod '__gc'`.
    pub(crate) const FIN: u16 = 1 << 10;
    /// The frame is running a debug hook (`CIST_HOOKED`, #15): the
    /// function the hook calls is named `hook '?'`, and `debug.getinfo`'s
    /// `r` option reports the transferred values.
    pub(crate) const HOOKED: u16 = 1 << 11;
    /// A Lua frame running a metamethod for the Lua frame below it, pushed
    /// by the threaded interpreter instead of a nested `State::call` (#150).
    /// Its return completes the caller's interrupted instruction
    /// (`luaV_finishOp`). Its push counts in the thread's `n_ccalls`, as
    /// `luaT_callTMres`'s `luaD_call` does, so its return uncounts it unless
    /// it survived a yield (`ThreadInner::tm_floor`). Only Lua frames have
    /// it, so it shares its bit with [`RECST_MASK`], which only Rust frames
    /// use.
    pub(crate) const TMRES: u16 = 1 << 12;
    /// A Lua frame that a protected call runs, pushed by the threaded
    /// interpreter with the Rust frame of `pcall` or `xpcall` below it
    /// instead of through `State::pcall_k` (#159). Its return finishes the
    /// protected call (`finishpcall`), and an error inside it is recovered
    /// there by `State::execute_from`. The `pcall` frame's otherwise unused
    /// `savedpc`, `nextraargs` and `nres` hold the `n_ccalls`, `nny` and
    /// `errfunc` to restore. Like [`TMRES`], only Lua frames have it, so it
    /// shares its bit with [`RECST_MASK`].
    pub(crate) const PCALLED: u16 = 1 << 13;
    /// Shift of the recovered error status (`CIST_RECST`).
    pub(crate) const RECST_SHIFT: u16 = 12;
    /// Mask of the recovered error status (`CIST_RECST`).
    pub(crate) const RECST_MASK: u16 = 0xf << RECST_SHIFT;
}

/// The debug hook state of a thread (the hook fields of `lua_State`, #15).
///
/// The only hook is the one of the debug library (`hookf` of `ldblib.c`):
/// `debug.sethook` stores the Lua function in the registry's `_HOOKKEY`
/// table under the thread and sets [`hook`](Self::hook) and the mask.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct HookState {
    /// Whether the thread has a hook (`hook != NULL`).
    pub(crate) hook: bool,
    /// The events the hook wants (`hookmask`): `hook::MASK*`.
    pub(crate) mask: u8,
    /// The instructions between two count events (`basehookcount`).
    pub(crate) base_count: i32,
    /// The instructions left until the next count event (`hookcount`).
    pub(crate) count: i32,
    /// Whether a hook is running, so no other hook runs (`!allowhook`).
    pub(crate) in_hook: bool,
    /// The instruction of the last line event, or of the call a frame
    /// returned to (`oldpc`).
    pub(crate) oldpc: u32,
    /// The first value a call or return event transfers, relative to the
    /// function's slot (`transferinfo.ftransfer`).
    pub(crate) ftransfer: u32,
    /// The number of values transferred (`transferinfo.ntransfer`).
    pub(crate) ntransfer: u32,
}

impl HookState {
    /// The hook state of a new thread created by a thread with `self`
    /// (`lua_newthread`): the same hook, mask and count, with the count
    /// restarted.
    pub(crate) fn inherited(&self) -> HookState {
        HookState {
            hook: self.hook,
            mask: self.mask,
            base_count: self.base_count,
            count: self.base_count,
            ..HookState::default()
        }
    }
}

/// The hook masks and events (`LUA_MASK*` and `LUA_HOOK*` of `lua.h`).
pub(crate) mod hook {
    /// Call events (`LUA_MASKCALL`).
    pub(crate) const MASKCALL: u8 = 1 << 0;
    /// Return events (`LUA_MASKRET`).
    pub(crate) const MASKRET: u8 = 1 << 1;
    /// Line events (`LUA_MASKLINE`).
    pub(crate) const MASKLINE: u8 = 1 << 2;
    /// Count events (`LUA_MASKCOUNT`).
    pub(crate) const MASKCOUNT: u8 = 1 << 3;

    /// A hook event (`LUA_HOOK*`): its index is the reference's code.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Event {
        Call,
        Return,
        Line,
        Count,
        TailCall,
    }

    impl Event {
        /// The name the debug library passes to the hook (`hooknames`).
        pub(crate) fn name(self) -> &'static str {
            match self {
                Event::Call => "call",
                Event::Return => "return",
                Event::Line => "line",
                Event::Count => "count",
                Event::TailCall => "tail call",
            }
        }
    }
}

/// How a continuation is called (the `status` argument of a
/// `lua_KFunction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KStatus {
    /// The call ended normally (`LUA_OK`): the Rust function calls its
    /// continuation itself after `call_k`/`pcall_k` returned.
    Ok,
    /// The call was interrupted by a yield and has been resumed
    /// (`LUA_YIELD`).
    Yield,
    /// The protected call of `pcall_k` ended with an error, after it was
    /// resumed. The error object is on top of the stack.
    Error(Status),
}

/// A continuation of a Rust function (`lua_KFunction` with its
/// `lua_KContext`): what runs instead of the rest of the function when a
/// call it made through `call_k` or `pcall_k` is resumed after a yield,
/// since the Rust frames of the function are gone by then. It returns the
/// function's number of results, like a [`RustFn`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Continuation {
    pub(crate) func: fn(&mut State, KStatus, usize) -> Result<usize, LuaError>,
    pub(crate) ctx: usize,
}

/// Continuation state stored out-of-line on [`ThreadInner`] only for frames
/// that use `call_k`, `pcall_k`, or `yield_k` with a continuation, keeping
/// [`CallInfo`] at 32 bytes.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct FrameCont {
    /// For Rust functions: the continuation (`u.c.k` and `u.c.ctx`).
    pub(crate) k: Option<Continuation>,
    /// For Rust functions in `pcall_k` with a continuation: the stack slot
    /// of the called function, where the error object goes (`u2.funcidx`).
    pub(crate) funcidx: u32,
    /// For Rust functions in `pcall_k` with a continuation: the message
    /// handler to restore afterwards (`u.c.old_errfunc`).
    pub(crate) old_errfunc: u32,
}

/// A call frame (`CallInfo`, 32 bytes). Positions are stack indices, so they
/// stay valid when the stack is reallocated.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CallInfo {
    /// The function's slot (`func`). Its arguments follow it.
    pub(crate) func: usize,
    /// The end of the frame's part of the stack (`top`).
    pub(crate) top: usize,
    /// For Lua functions: the index of the next instruction (`savedpc`).
    pub(crate) savedpc: u32,
    /// The number of results the caller wants, -1 for all (`nresults`).
    pub(crate) nresults: i16,
    /// [`cist`] flags, the `__call` count, and the recovered error status
    /// (`callstatus`).
    pub(crate) status: u16,
    /// For vararg Lua functions with hidden arguments: their number
    /// (`nextraargs`).
    pub(crate) nextraargs: u32,
    /// The number of results of a return that is closing variables
    /// (`u2.nres`, #38), or for a Rust function that yielded, the number of
    /// values it yielded on top of the stack (`u2.nyield`).
    pub(crate) nres: u32,
}

impl CallInfo {
    /// The base frame of a thread (`base_ci`): a Rust frame whose function
    /// slot is the first stack slot.
    pub(crate) fn base() -> CallInfo {
        CallInfo::rust(0, 1 + LUA_MINSTACK, 0, cist::C)
    }

    /// A call frame for a Rust function.
    #[inline(always)]
    pub(crate) fn rust(func: usize, top: usize, nresults: i32, status: u16) -> CallInfo {
        CallInfo {
            func,
            top,
            savedpc: 0,
            nresults: nresults as i16,
            status,
            nextraargs: 0,
            nres: 0,
        }
    }

    /// A call frame for a Lua function.
    #[inline(always)]
    pub(crate) fn lua(func: usize, top: usize, nresults: i32, status: u16) -> CallInfo {
        CallInfo::rust(func, top, nresults, status)
    }

    /// Whether the frame runs a Lua function (`isLua`).
    #[inline]
    pub(crate) fn is_lua(&self) -> bool {
        self.status & cist::C == 0
    }

    /// The status of an error recovered after a yield (`get_recst`).
    #[inline]
    pub(crate) fn recst(&self) -> Option<Status> {
        Status::from_u32(u32::from(
            (self.status & cist::RECST_MASK) >> cist::RECST_SHIFT,
        ))
    }

    /// Sets the status of an error recovered after a yield (`set_recst`).
    #[inline]
    pub(crate) fn set_recst(&mut self, status: Option<Status>) {
        let bits = (status.map_or(0, |s| s as u16)) << cist::RECST_SHIFT;
        self.status = (self.status & !cist::RECST_MASK) | bits;
    }
}

/// The boxed body of a Lua thread (`lua_State`): a value stack, call frames,
/// and the counts of nested calls.
#[derive(Debug, Default)]
pub(crate) struct ThreadInner {
    /// The value stack. Its length is the stack size plus `EXTRA_STACK`
    /// (the reference's `stack` up to `stack_last + EXTRA_STACK`).
    pub(crate) stack: Vec<Value>,
    /// The first free slot (`top`).
    pub(crate) top: usize,
    /// The call frames, the running one last (`ci`).
    pub(crate) frames: Vec<CallInfo>,
    /// The open upvalues of this thread with their stack slots, sorted by
    /// slot (`openupval`).
    pub(crate) open_upvals: Vec<(usize, Gc<Upvalue>)>,
    /// Pending to-be-closed stack slots in increasing order (`tbclist`).
    pub(crate) tbc: Vec<usize>,
    /// Out-of-line continuation metadata for frames using `call_k`/`pcall_k`/`yield_k`.
    pub(crate) continuations: Vec<(usize, FrameCont)>,
    /// Nested calls through `State::call` (the low half of `nCcalls`).
    /// A resumed coroutine continues the count of the thread that resumed
    /// it.
    pub(crate) n_ccalls: u32,
    /// Metamethod frames ([`cist::TMRES`]) below this frame index survived
    /// a yield, so their return does not uncount them from `n_ccalls` (#150):
    /// a resume restarts the count from its resumer's, as Lua 5.5.1 does,
    /// and sets it to the frame count; pushing such a frame below it lowers
    /// it, since every frame above was popped by then.
    pub(crate) tm_floor: usize,
    /// Nested calls that do not allow a yield (the high half of `nCcalls`,
    /// `incnny`): calls of Rust functions without a continuation and
    /// message handlers. The main thread starts with 1, because it can
    /// never yield.
    pub(crate) nny: u32,
    /// The stack slot of the current message handler, 0 for none
    /// (`errfunc`). Set by protected calls with a handler (`xpcall`).
    pub(crate) errfunc: usize,
    /// Whether the thread is suspended in a yield or died of an error
    /// (`status`).
    pub(crate) status: ThreadStatus,
    /// The debug hook (#15).
    pub(crate) hooks: HookState,
    /// Total bytes owned by this thread's buffers outside its arena slot.
    pub(crate) extra_bytes: usize,
    /// Backward jumps the switch interpreter took while the stack was
    /// smaller than the threaded register window (#118). From
    /// `WINDOW_AFTER_BACKJUMPS` on, the next one grows the window. The
    /// `opcode-stats` build has no threaded interpreter.
    #[cfg(not(feature = "opcode-stats"))]
    pub(crate) slow_backjumps: u32,
    /// The running frame of a coroutine that the threaded interpreter
    /// suspended in `coroutine.yield` (#161), for its next resume to start
    /// from without loading the frame again. Every resume takes it, and
    /// resetting or recycling the thread drops it.
    #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
    pub(crate) parked: Option<crate::vm::Frame>,
    /// Set when the thread stops running (its arena slot gets it back), and
    /// cleared by the collector's atomic traversal, which shrinks the stack
    /// only of a thread that did not run since the previous one (#154). A
    /// thread in active use, such as the resumer of the running coroutine or
    /// a generator, would otherwise grow its threaded register window back
    /// after every collection, and that allocation brought the next one
    /// forward.
    pub(crate) ran_since_gc: bool,
}

/// A Lua thread (`lua_State`), boxed so switching between the running thread
/// and a coroutine in the heap swaps a single 8-byte pointer instead of
/// copying the entire struct.
#[derive(Debug)]
pub(crate) struct Thread(pub(crate) Box<ThreadInner>);

impl Default for Thread {
    #[inline]
    fn default() -> Self {
        Self(Box::default())
    }
}

impl core::ops::Deref for Thread {
    type Target = ThreadInner;

    #[inline(always)]
    fn deref(&self) -> &ThreadInner {
        &self.0
    }
}

impl core::ops::DerefMut for Thread {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut ThreadInner {
        &mut self.0
    }
}

/// The status of a thread (`lua_State::status`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ThreadStatus {
    /// Running, normal, not started yet, or finished (`LUA_OK`).
    #[default]
    Ok,
    /// Suspended in a yield (`LUA_YIELD`).
    Yield,
    /// Dead after an error (the error code); the error object is on top of
    /// its stack.
    Error(Status),
}

impl ThreadInner {
    /// Stores continuation state for frame `ci`.
    pub(crate) fn set_cont(&mut self, ci: usize, cont: FrameCont) {
        for (idx, entry) in self.continuations.iter_mut().rev() {
            if *idx == ci {
                *entry = cont;
                return;
            }
        }
        self.continuations.push((ci, cont));
    }

    /// Reads continuation state for frame `ci` (default if none recorded).
    #[inline]
    pub(crate) fn get_cont(&self, ci: usize) -> FrameCont {
        if self.continuations.is_empty() {
            return FrameCont::default();
        }
        for &(idx, cont) in self.continuations.iter().rev() {
            if idx == ci {
                return cont;
            }
        }
        FrameCont::default()
    }

    /// Removes continuation entries for frames `>= ci`.
    #[inline]
    pub(crate) fn clear_cont_from(&mut self, ci: usize) {
        if !self.continuations.is_empty() {
            self.continuations.retain(|(idx, _)| *idx < ci);
        }
    }

    /// Pushes a call frame (`next_ci`), keeping `extra_bytes` right when
    /// the frame list grows.
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn push_frame(&mut self, frame: CallInfo) {
        if self.frames.len() == self.frames.capacity() {
            self.grow_frames();
        }
        self.frames.push(frame);
    }

    /// Makes room for more call frames and counts them.
    #[cold]
    fn grow_frames(&mut self) {
        self.frames.reserve(1);
        self.refresh_extra_bytes();
    }

    /// Recalculates `extra_bytes` from vector capacities.
    #[inline]
    pub(crate) fn refresh_extra_bytes(&mut self) {
        self.extra_bytes = self.stack.capacity() * core::mem::size_of::<Value>()
            + self.frames.capacity() * core::mem::size_of::<CallInfo>()
            + self.open_upvals.capacity() * core::mem::size_of::<(usize, Gc<Upvalue>)>()
            + self.tbc.capacity() * core::mem::size_of::<usize>();
    }

    /// The part of the stack that can hold live values: up to the top or
    /// the top of any frame, whichever is higher (`stackinuse` without the
    /// `+ 1`).
    pub(crate) fn live_len(&self) -> usize {
        let frames = self.frames.iter().map(|ci| ci.top);
        let pending = self.tbc.last().map_or(0, |slot| slot + 1);
        frames
            .fold(self.top.max(pending), usize::max)
            .min(self.stack.len())
    }

    /// Clears the dead part of the stack, so that it keeps nothing alive:
    /// everything above the top, as the atomic phase of `traversethread`
    /// does. The registers of a Lua frame above the top are dead at every
    /// safe point (the VM sets the top to the limit of the live values
    /// first, as `checkGC` and `Protect` do), and a pending to-be-closed
    /// slot is always kept. [`live_len`](Self::live_len) (`stackinuse`) is
    /// higher; it decides how far the stack may shrink.
    pub(crate) fn clear_dead(&mut self) {
        let live = self.live_top();
        for slot in &mut self.stack[live..] {
            *slot = Value::Nil;
        }
    }

    /// The end of the live part of the stack: the top, or past a pending
    /// to-be-closed slot above it.
    fn live_top(&self) -> usize {
        let pending = self.tbc.last().map_or(0, |slot| slot + 1);
        self.top.max(pending).min(self.stack.len())
    }
}

impl Thread {
    /// Wraps a [`ThreadInner`] on the heap.
    #[inline]
    pub(crate) fn from_inner(inner: ThreadInner) -> Thread {
        Thread(Box::new(inner))
    }

    /// A thread with a stack of the initial size, holding only the base
    /// frame (`stack_init`): a Rust frame whose function slot is the first
    /// stack slot (`base_ci`).
    pub(crate) fn with_base_frame() -> Thread {
        let mut thread = Thread::with_basic_stack();
        thread.frames.reserve(8);
        thread.top = 1;
        thread.frames.push(CallInfo::base());
        thread.refresh_extra_bytes();
        thread
    }
}

impl Trace for Thread {
    /// Marks the live part of the stack (`traversethread`: up to the top,
    /// and any pending to-be-closed slot) and the open upvalues. The dead
    /// part above it is cleared, not marked: for the running thread before
    /// every collection step (`State::with_roots`), for the others when the
    /// atomic phase traverses them (`Heap::blacken`), so it never holds a
    /// value that a collection freed.
    fn trace(&self, tracer: &mut Tracer) {
        for &value in &self.stack[..self.live_top()] {
            tracer.mark_value(value);
        }
        for &(_, uv) in &self.open_upvals {
            tracer.mark(uv);
        }
    }
}

#[cfg(test)]
impl LuaFunction {
    /// A closure of an empty prototype without upvalues, for tests of the
    /// heap.
    pub(crate) fn alloc_for_tests(heap: &mut crate::heap::Heap) -> Gc<LuaFunction> {
        let data = Rc::new(ProtoData::new(
            Proto::new(Some(Rc::from(&b"=test"[..]))),
            Box::new([]),
            Box::new([]),
            Box::new([]),
        ));
        let proto = heap.alloc(LuaProto { data: data.clone() });
        heap.alloc(LuaFunction {
            proto,
            data,
            upvals: Upvals::Inline0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heap::{GcRef, Heap};
    use crate::table::Table;
    use alloc::vec;

    /// An upvalue for tests that does not need a running thread.
    fn closed_upvalue(heap: &mut Heap) -> Gc<Upvalue> {
        heap.alloc(Upvalue::Closed(Value::Nil))
    }

    fn traced<T: Trace>(value: &T) -> Vec<GcRef> {
        let mut tracer = Tracer::new();
        value.trace(&mut tracer);
        let mut marked = Vec::new();
        while let Some(r) = tracer.pop() {
            marked.push(r);
        }
        marked.reverse();
        marked
    }

    #[test]
    fn upvals_inline_and_heap_storage() {
        let mut heap = Heap::default();
        let a = closed_upvalue(&mut heap);
        let b = closed_upvalue(&mut heap);
        let c = closed_upvalue(&mut heap);

        let empty = Upvals::from(Vec::new());
        assert!(matches!(empty, Upvals::Inline0));
        assert!(empty.as_slice().is_empty());
        let mut empty = empty;
        assert!(empty.as_mut_slice().is_empty());
        assert_eq!(empty.heap_bytes(), 0);

        let one = Upvals::from(vec![a]);
        assert!(matches!(one, Upvals::Inline1(_)));
        assert_eq!(one.as_slice(), &[a][..]);
        assert_eq!(one.heap_bytes(), 0);

        let two = Upvals::from(vec![a, b]);
        assert!(matches!(two, Upvals::Inline2(_)));
        assert_eq!(two.as_slice(), &[a, b][..]);
        assert_eq!(two.heap_bytes(), 0);

        let three = Upvals::from(vec![a, b, c]);
        assert!(matches!(three, Upvals::Heap(_)));
        assert_eq!(three.as_slice(), &[a, b, c][..]);
        assert_eq!(three.heap_bytes(), 3 * core::mem::size_of::<Gc<Upvalue>>());

        // The mutable view reaches every storage form.
        for upvals in [one, two, three] {
            let mut upvals = upvals;
            upvals.as_mut_slice()[0] = c;
            assert_eq!(upvals.as_slice()[0], c);
        }
    }

    #[test]
    fn upvals_from_boxed_slices() {
        let mut heap = Heap::default();
        let a = closed_upvalue(&mut heap);
        let b = closed_upvalue(&mut heap);
        let c = closed_upvalue(&mut heap);

        let empty: Upvals = Box::<[Gc<Upvalue>]>::from([]).into();
        assert!(matches!(empty, Upvals::Inline0));
        let one: Upvals = Box::<[Gc<Upvalue>]>::from([a]).into();
        assert!(matches!(one, Upvals::Inline1(_)));
        assert_eq!(one.as_slice(), &[a][..]);
        let two: Upvals = Box::<[Gc<Upvalue>]>::from([a, b]).into();
        assert!(matches!(two, Upvals::Inline2(_)));
        assert_eq!(two.as_slice(), &[a, b][..]);
        let three: Upvals = Box::<[Gc<Upvalue>]>::from([a, b, c]).into();
        assert!(matches!(three, Upvals::Heap(_)));
        assert_eq!(three.as_slice(), &[a, b, c][..]);
    }

    #[test]
    fn tracing_closures_marks_the_prototype_and_every_upvalue() {
        let mut heap = Heap::default();
        let a = closed_upvalue(&mut heap);
        let b = closed_upvalue(&mut heap);
        let f = LuaFunction::alloc_for_tests(&mut heap);
        let (proto, data) = {
            let f = heap.get(f).unwrap();
            (f.proto, f.data.clone())
        };
        assert_eq!(traced(heap.get(f).unwrap()), [GcRef::Proto(proto)]);

        for (upvals, expected) in [
            (Upvals::Inline1([a]), vec![a]),
            (Upvals::Inline2([a, b]), vec![a, b]),
            (
                Upvals::Heap(vec![a, b, a].into_boxed_slice()),
                vec![a, b, a],
            ),
        ] {
            let closure = heap.alloc(LuaFunction {
                proto,
                data: data.clone(),
                upvals,
            });
            let mut expected: Vec<GcRef> = expected.into_iter().map(GcRef::Upvalue).collect();
            expected.insert(0, GcRef::Proto(proto));
            assert_eq!(traced(heap.get(closure).unwrap()), expected);
        }
    }

    #[test]
    fn tracing_an_open_upvalue_marks_its_thread() {
        let mut heap = Heap::default();
        let thread = heap.alloc(Thread::default());
        let open = Upvalue::Open { thread, index: 1 };
        assert_eq!(traced(&open), [GcRef::Thread(thread)]);
        let value = Value::Integer(7);
        assert!(traced(&Upvalue::Closed(value)).is_empty());
        let s = heap.new_string(b"x");
        assert_eq!(
            traced(&Upvalue::Closed(Value::String(s))),
            [GcRef::String(s)]
        );
    }

    #[test]
    fn rust_upvals_accessors() {
        let zero = RustUpvals::Inline0;
        assert_eq!(zero.len(), 0);
        assert!(zero.is_empty());
        assert!(zero.get(0).is_none());
        let mut zero = zero;
        assert!(zero.get_mut(0).is_none());
        assert!(zero.as_slice().is_empty());
        assert_eq!(zero.heap_bytes(), 0);

        let one = RustUpvals::Inline1([Value::Integer(1)]);
        assert_eq!(one.len(), 1);
        assert!(!one.is_empty());
        assert!(matches!(one.get(0), Some(Value::Integer(1))));
        assert!(one.get(1).is_none());
        assert!(matches!(one[0], Value::Integer(1)));
        assert_eq!(one.as_slice().len(), 1);
        assert!(matches!(one.as_slice()[0], Value::Integer(1)));
        assert_eq!(one.heap_bytes(), 0);
        let mut one = one;
        *one.get_mut(0).unwrap() = Value::Integer(2);
        assert!(matches!(one[0], Value::Integer(2)));

        let mut heap_upvals = RustUpvals::from(Box::from([Value::Integer(1), Value::Nil]));
        assert_eq!(heap_upvals.len(), 2);
        assert_eq!(heap_upvals.heap_bytes(), 2 * core::mem::size_of::<Value>());
        assert!(matches!(heap_upvals.get(1), Some(Value::Nil)));
        assert!(heap_upvals.get(2).is_none());
        assert!(heap_upvals.get_mut(2).is_none());
        *heap_upvals.get_mut(1).unwrap() = Value::Boolean(true);
        assert!(matches!(heap_upvals[1], Value::Boolean(true)));

        // The boxed conversion keeps the inline forms.
        assert!(matches!(
            RustUpvals::from(Box::<[Value]>::from([])),
            RustUpvals::Inline0
        ));
        assert!(matches!(
            RustUpvals::from(Box::from([Value::Nil])),
            RustUpvals::Inline1(_)
        ));
        assert!(matches!(heap_upvals, RustUpvals::Heap(_)));
    }

    #[test]
    fn tracing_a_rust_function_marks_its_upvalues() {
        let mut heap = Heap::default();
        let s = heap.new_string(b"x");
        assert!(
            traced(&RustFunction {
                func: |_| Ok(0),
                upvalues: RustUpvals::Inline0,
                closure: None,
            })
            .is_empty()
        );
        let function = RustFunction {
            func: |_| Ok(0),
            upvalues: RustUpvals::Inline1([Value::String(s)]),
            closure: None,
        };
        assert_eq!(traced(&function), [GcRef::String(s)]);
    }

    #[test]
    fn debug_impls_name_every_object() {
        let function = RustFunction::default();
        let text = alloc::format!("{function:?}");
        assert!(text.contains("RustFunction"), "{text}");
        assert!(text.contains("closure: false"), "{text}");

        let mut heap = Heap::default();
        let mt = heap.alloc(Table::default());
        let userdata = Userdata {
            metatable: Some(mt),
            user_values: Box::new([Value::Integer(1)]),
            payload: Some(Box::new(42u64)),
        };
        let text = alloc::format!("{userdata:?}");
        assert!(text.contains("Userdata"), "{text}");
        assert!(text.contains("payload: Some"), "{text}");
        let bare = Userdata::default();
        let text = alloc::format!("{bare:?}");
        assert!(text.contains("payload: None"), "{text}");
    }

    /// A non-zero-sized payload, to exercise the default `heap_bytes`.
    struct Payload64 {
        value: u64,
    }

    impl Payload for Payload64 {}

    #[test]
    fn userdata_heap_bytes_count_user_values_and_payload() {
        let payload = Payload64 { value: 42 };
        assert_eq!(payload.value, 42);
        let userdata = Userdata {
            user_values: Box::new([Value::Nil; 2]),
            payload: Some(Box::new(payload)),
            ..Userdata::default()
        };
        assert_eq!(
            userdata.heap_bytes(),
            2 * core::mem::size_of::<Value>() + core::mem::size_of::<Payload64>()
        );
        assert_eq!(Userdata::default().heap_bytes(), 0);
    }

    #[test]
    fn tracing_userdata_marks_metatable_and_user_values() {
        let mut heap = Heap::default();
        let table = heap.alloc(Table::default());
        let string = heap.new_string(b"v");
        let userdata = heap.alloc(Userdata {
            metatable: Some(table),
            user_values: Box::new([Value::String(string), Value::Integer(1)]),
            payload: None,
        });
        assert_eq!(
            traced(heap.get(userdata).unwrap()),
            [GcRef::Table(table), GcRef::String(string)]
        );
    }

    #[test]
    fn payload_heap_bytes_defaults_to_its_size() {
        assert_eq!(
            Payload::heap_bytes(&Payload64 { value: 0 }),
            core::mem::size_of::<Payload64>()
        );
    }

    #[test]
    fn call_info_helpers() {
        let mut ci = CallInfo::lua(2, 8, -1, cist::TAIL);
        assert!(ci.is_lua());
        assert!(!CallInfo::rust(0, 1, 0, cist::C).is_lua());
        ci.set_recst(Some(Status::Yield));
        assert_eq!(ci.recst(), Some(Status::Yield));
        ci.set_recst(None);
        assert_eq!(ci.recst(), None);
    }
}
