//! Loop-tier framework: hotness tracking, per-prototype kernel caching, a small
//! register-IR kernel representation, and one executor with a fixed side-exit
//! contract (no equivalent in reference Lua `lvm.c`; hooks into the backedges
//! of `luaV_execute`).
//!
//! Enabled behind the opt-in `jit` Cargo feature (and disabled when
//! `opcode-stats` is active or when a thread has debug hooks installed).
//!
//! # Lifecycle of a loop
//!
//! 1. **Inline fast-skip check.** Every backedge (`OP_FORLOOP` integer and
//!    float, `OP_TFORLOOP`, and backward `OP_JMP` including conditional
//!    backward jumps of `repeat ... until` loops) reads a single `isize` hint
//!    from [`ProtoLoopCache::should_skip`] on the active [`ProtoData`].
//!    - If the hint matches the backedge's PC (or is [`SKIP_ALL`], meaning
//!      every backedge of that [`BackedgeKind`] in the prototype is cached
//!      negative), the interpreter stays on its normal hot path with zero
//!      function calls and zero callee-saved register spills.
//!    - Otherwise, the interpreter tail-calls (in `threaded.rs`) or calls (in
//!      `execute.rs`) a `#[cold] #[inline(never)]` helper that enters
//!      [`on_backedge`].
//! 2. **Hotness counting.** The first backedge seen in a prototype counts up to
//!    [`HOT_THRESHOLD`] inside an inline 64-bit `Cell` on [`ProtoLoopCache`]
//!    with zero heap allocation. Only once a loop reaches [`HOT_THRESHOLD`] or
//!    a second distinct backedge runs in the same prototype does
//!    [`ProtoLoopCache`] lazily allocate a [`LoopTable`] (bounded by
//!    [`Heap::has_headroom`] and accounted in [`ProtoData::heap_bytes`]).
//! 3. **Static recognition (once per `(backedge_pc, BackedgeKind)`).** When a
//!    loop's counter hits [`HOT_THRESHOLD`], [`recognize`] dispatches to the
//!    shape recognizer modules ([`arith`], [`array`], [`nested`],
//!    [`whileloop`], [`generic`]) with a read-only [`RecognizeCtx`]. An
//!    integer numeric `for` is also offered to [`nested`] at its first
//!    backedge (#139): each iteration of an outer loop already ran a whole
//!    inner loop, so waiting for [`HOT_THRESHOLD`] would waste most of it. Both positive
//!    ([`LoopKernel`]) and negative results are cached in [`LoopTable`]. A
//!    negative result updates the inline skip hint so subsequent iterations
//!    never re-enter [`on_backedge`].
//! 4. **Kernel execution and side exit.** A cached [`LoopKernel`] runs via
//!    [`execute_kernel`] in bounded batches of at most [`BATCH_LIMIT`]
//!    iterations.
//!
//! # Side-exit contract
//!
//! Every kernel executed by [`execute_kernel`] must uphold five invariants
//! (also documented in `docs/vm.md` and enforced by unit tests):
//!
//! 1. **Whole iterations only.** A kernel commits complete iterations
//!    atomically. If any dynamic guard fails before or during an iteration
//!    (wrong value tag, missing array slot, metatable present, division by
//!    zero, etc.), none of that iteration's register or table writes are
//!    visible when the kernel returns.
//! 2. **Exact interpreter resume state.** On return, registers and the PC
//!    (either via [`ExecOutcome::Continue`] for the caller's normal backedge
//!    step or [`ExecOutcome::JumpTo`] for an explicit target PC) leave the VM
//!    at the exact instruction where regular interpretation would have been
//!    after the committed iterations.
//! 3. **No GC safe points.** Kernels receive [`ExecCtx`] (never `&mut State`),
//!    cannot re-enter Lua, cannot invoke finalizers, and never trigger GC.
//! 4. **No allocations during execution.** Kernels never allocate on the Lua
//!    [`Heap`] or on the Rust heap during [`execute_kernel`]. (One-time cache
//!    allocation during recognition happens outside kernel execution and is
//!    accounted in [`ProtoData::heap_bytes`].)
//! 5. **Bounded interrupt latency.** Every kernel checks
//!    `ctx.interrupt.load(Ordering::Relaxed)` before starting a batch and at
//!    least once per [`BATCH_LIMIT`] iterations; if set, it returns without
//!    running another batch so the backedge bails to `FastExit::Trap`. The
//!    commit pass of a folded nested loop ([`nested`]) is the one exception:
//!    no state halfway through it matches the interpreter, so it runs
//!    without checks and is capped at `nested::FOLD_MAX_ELEMS` elements.
//!
//! # Kernel representation
//!
//! [`LoopKernel`] is a small register IR describing straight-line loop bodies
//! as pure plain-old-data descriptors (no GC handles or [`Value`]s, so
//! [`LuaProto::trace`](crate::value::LuaProto) needs no changes). Constant
//! operands are referenced by constant-pool index into `ProtoData::constants`.
//! Follow-up recognizers (#127, #123, #139, #124, #125) own disjoint modules
//! (`arith.rs`, `array.rs`, `nested.rs`, `whileloop.rs`, `generic.rs`) and
//! either emit existing [`LoopKernel`] variants or extend [`LoopKernel`] /
//! [`KernelOp`].

mod arith;
mod array;
mod generic;
mod nested;
mod whileloop;

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::fmt;
use core::mem::size_of;
use core::sync::atomic::Ordering;

use crate::atomics::AtomicBool;
use crate::compile::opcodes::{OpCode, arg_a, arg_b, arg_bx, arg_c, arg_sj, get_opcode};
use crate::heap::{Gc, Heap};
use crate::value::{LuaFunction, ProtoData, Thread, Upvalue, Value};

/// Number of backedge executions before recognition is attempted for a loop.
pub(crate) const HOT_THRESHOLD: u32 = 64;

/// Consecutive [`ExecOutcome::Reject`]s after which a compiled loop is demoted
/// to the negative cache (#125): a kernel whose entry guard keeps failing,
/// such as a generic `for` over a coroutine generator instead of `pairs`,
/// would otherwise pay the guard on every backedge forever.
const REJECT_LIMIT: u16 = 64;

/// Visits of the prototype's negative loops (the first backedge of each run
/// of a sealed one, every backedge of another) after which a loop that
/// backed off is tried again (#158): a compiled kernel
/// whose runs complete no iteration (it stops at a metamethod) backs off
/// after [`REJECT_LIMIT`] such runs in a row instead of running at every
/// backedge. Doubles with each further back-off of the loop, up to
/// `RETRY_BASE << RETRY_MAX_LEVEL`.
const RETRY_BASE: u32 = 16;
/// Highest back-off level (see [`RETRY_BASE`]).
const RETRY_MAX_LEVEL: u8 = 10;

/// Maximum number of loop iterations executed in one kernel batch between
/// interrupt checks.
pub(crate) const BATCH_LIMIT: u64 = 4096;

/// Static flag always `true`, used as `FastState::backedge_trap` while the
/// active prototype still has counting or compiled loops. Once a prototype's
/// backedges are all cached negative (or while executing inside a sealed
/// negative inner loop), `FastState::backedge_trap` switches directly to
/// `ctx.interrupt`, removing all hot-loop overhead from the fast backedge path.
static HOTLOOP_WATCH: AtomicBool = AtomicBool::new(true);

/// Bit in [`ProtoLoopCache::quiet`] set once every static `(backedge_pc, kind)`
/// in this prototype is cached [`LoopState::Negative`] (#142).
const QUIET_ALL_NEG: u8 = 1;

/// Bit in [`ProtoLoopCache::quiet`] set while running inside a sealed negative
/// numeric `for` loop of this prototype (#129).
const QUIET_SEALED: u8 = 2;

/// Bit in [`ProtoLoopCache::quiet`] set when the prototype has no `OP_FORLOOP`
/// and no backward `OP_JMP` (#160), so [`ProtoLoopCache::fresh_trap_flag`]
/// starts `exec_threaded_fresh` with `interrupt`.
const QUIET_UNPOLLED: u8 = 4;

/// Sentinel stored in [`ProtoLoopCache::skip`] when no negative fast-skip PC
/// is active for a [`BackedgeKind`].
const NO_SKIP: usize = usize::MAX;

/// [`ProtoLoopCache::trap_backedges`]: not classified yet (the prototype has
/// not entered `State::proto_cache`), so prototype switches re-arm the trap.
const TRAP_UNKNOWN: u8 = 0;

/// [`ProtoLoopCache::trap_backedges`]: the prototype has at least one
/// backedge that polls `FastState::backedge_trap`.
const TRAP_POLLED: u8 = 1;

/// [`ProtoLoopCache::trap_backedges`]: the prototype has no `OP_FORLOOP` and
/// no backward `OP_JMP`, so nothing reads `FastState::backedge_trap` while it
/// runs and prototype switches into it leave the trap alone (#142).
const TRAP_UNPOLLED: u8 = 2;

/// Out-of-line cold helper returning [`HOTLOOP_WATCH`] so `exec_threaded` and
/// `exec_threaded_fresh` keep the quiet/unpolled `interrupt` path branch-free
/// on fallthrough (#160).
#[cfg_attr(debug_assertions, allow(dead_code))]
#[cold]
#[inline(never)]
fn hotloop_watch() -> &'static AtomicBool {
    &HOTLOOP_WATCH
}

/// Bit in [`ProtoLoopCache::probe`] indicating that tracking has been promoted
/// from the inline single-loop slot to the heap-allocated [`LoopTable`].
const PROBE_PROMOTED_BIT: u64 = 1 << 61;

/// Bit mask for the 31-bit backedge PC packed into [`ProtoLoopCache::probe`].
const PROBE_PC_MASK: u64 = (1 << 31) - 1;

/// Bit mask for the 30-bit hotness count packed into [`ProtoLoopCache::probe`].
const PROBE_COUNT_MASK: u64 = (1 << 30) - 1;

/// Growth quantum when expanding [`LoopTable::entries`].
const ENTRIES_GROW_STEP: usize = 4;

/// Which interpreter backedge reached the loop tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum BackedgeKind {
    /// Integer numeric `for` loop (`OP_FORLOOP` with integer control registers).
    ForInt = 0,
    /// Float numeric `for` loop (`OP_FORLOOP` with float control registers).
    ForFloat = 1,
    /// Generic `for` loop (`OP_TFORLOOP`).
    TFor = 2,
    /// Backward `OP_JMP` (both `while` backedges and conditional `repeat ... until` backedges).
    Jump = 3,
}

impl BackedgeKind {
    #[inline]
    pub(crate) fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::ForInt,
            1 => Self::ForFloat,
            2 => Self::TFor,
            _ => Self::Jump,
        }
    }
}

/// Read-only view of a hot loop backedge passed to shape recognizers.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RecognizeCtx<'a> {
    /// Which backedge kind reached [`HOT_THRESHOLD`].
    pub(crate) kind: BackedgeKind,
    /// Full bytecode slice of the enclosing prototype.
    pub(crate) code: &'a [u32],
    /// Prototype constants (`ProtoData::constants`).
    #[allow(dead_code)]
    pub(crate) constants: &'a [Value],
    /// PC immediately after the backedge instruction (`code[backedge_pc - 1]`
    /// is the backedge instruction itself).
    pub(crate) backedge_pc: usize,
    /// First instruction of the loop (`loop_start < backedge_pc`).
    pub(crate) loop_start: usize,
    /// Raw 32-bit backedge instruction (`code[backedge_pc - 1]`).
    pub(crate) instr: u32,
}

/// Runtime state passed to [`execute_kernel`].
///
/// Kernels intentionally have no `&mut State`, so they cannot re-enter Lua,
/// invoke debug hooks, or reach a GC safe point.
pub(crate) struct ExecCtx<'a> {
    /// Active 256-slot register window of the running Lua frame.
    pub(crate) regs: &'a mut [Value; 256],
    /// Prototype constants (`ProtoData::constants`).
    #[allow(dead_code)]
    pub(crate) constants: &'a [Value],
    /// The Lua heap (for table reads/writes in array/generic kernels; kernels
    /// must never allocate or trigger GC safe points).
    #[allow(dead_code)]
    pub(crate) heap: &'a mut Heap,
    /// Shared interrupt flag; kernels check this at least once per batch.
    pub(crate) interrupt: &'a AtomicBool,
}

/// Optional frame environment supplied by interpreter backedges for kernels
/// that resolve upvalues (`GETUPVAL`) without mutating [`ExecCtx`].
pub(crate) struct BackedgeEnv<'a> {
    pub(crate) cl: Gc<LuaFunction>,
    pub(crate) uv0: Option<Gc<Upvalue>>,
    pub(crate) uv1: Option<Gc<Upvalue>>,
    pub(crate) thread_ref: Gc<Thread>,
    pub(crate) below: &'a [Value],
}

/// What the backedge hook should do after [`on_backedge`] / [`execute_kernel`]
/// returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExecOutcome {
    /// Registers and loop control slots are ready for the interpreter's normal
    /// backedge instruction to advance and dispatch as usual.
    Continue,
    /// The kernel committed whole iterations and chose the exact next PC to
    /// resume at; the interpreter checks `interrupt` and dispatches to this PC.
    #[allow(dead_code)]
    JumpTo(usize),
    /// The kernel's entry guard failed before it touched any register (for
    /// example, a generic `for` whose iterator is not `next`/`ipairs`); the
    /// interpreter continues exactly as for [`ExecOutcome::Continue`].
    /// [`on_backedge_with_env`] demotes the loop after [`REJECT_LIMIT`]
    /// consecutive rejects. Never leaves [`on_backedge_with_env`] packed.
    Reject,
}

/// Bit mask for the `silence` flag packed in [`on_backedge`]'s `u64` return value.
pub(crate) const RESULT_SILENCE: u64 = 1;
/// Bit mask for the `JumpTo` tag packed in [`on_backedge`]'s `u64` return value.
pub(crate) const RESULT_IS_JUMP: u64 = 2;

/// Packs `(kind, instr)` into a single `u64` so [`on_backedge`] takes at most
/// 6 register arguments on x86-64 SysV ABI and callers in `threaded.rs` keep
/// guaranteed sibling tail calls to `dispatch`.
#[inline(always)]
pub(crate) const fn pack_kind_instr(kind: BackedgeKind, instr: u32) -> u64 {
    ((kind as u64) << 32) | (instr as u64)
}

/// Packs `(outcome, silence)` into a single `u64` returned in one register so
/// `threaded.rs` trap helpers have no `sret` stack slot and keep guaranteed
/// sibling tail calls to `dispatch`.
#[inline(always)]
const fn pack_result(outcome: ExecOutcome, silence: bool) -> u64 {
    let s = if silence { RESULT_SILENCE } else { 0 };
    match outcome {
        ExecOutcome::Continue | ExecOutcome::Reject => s,
        ExecOutcome::JumpTo(dst) => ((dst as u64) << 2) | RESULT_IS_JUMP | s,
    }
}

/// Decodes the [`ExecOutcome`] from [`on_backedge`]'s packed `u64` return value.
#[inline(always)]
pub(crate) const fn unpack_outcome(packed: u64) -> ExecOutcome {
    if packed & RESULT_IS_JUMP != 0 {
        ExecOutcome::JumpTo((packed >> 2) as usize)
    } else {
        ExecOutcome::Continue
    }
}

/// Decodes the `silence` hint from [`on_backedge`]'s packed `u64` return value.
#[cfg_attr(debug_assertions, allow(dead_code))]
#[inline(always)]
pub(crate) const fn unpack_silence(packed: u64) -> bool {
    packed & RESULT_SILENCE != 0
}

/// One straight-line register-IR instruction inside a [`LoopKernel`].
///
/// All register indices are `u8` (indexing into the 256-slot fast register
/// window without bounds checks). None of the variants hold GC handles or
/// [`Value`]s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum KernelOp {
    /// `regs[dst] = regs[lhs].wrapping_add(regs[rhs])` (integer operands).
    AddInt { dst: u8, lhs: u8, rhs: u8 },
    /// `regs[dst] = regs[lhs].wrapping_sub(regs[rhs])` (integer operands).
    SubInt { dst: u8, lhs: u8, rhs: u8 },
    /// `regs[dst] = regs[lhs].wrapping_mul(regs[rhs])` (integer operands).
    MulInt { dst: u8, lhs: u8, rhs: u8 },
    /// `regs[dst] = regs[lhs].wrapping_add(i64::from(imm))` (integer operand).
    AddIntImm { dst: u8, lhs: u8, imm: i8 },
    /// `regs[dst] = regs[src]` (integer register copy).
    MoveInt { dst: u8, src: u8 },
}

/// Register-IR kernel for an integer numeric `for` loop (`OP_FORLOOP`).
///
/// Executed right after `OP_FORLOOP` has decremented `count` (`regs[base]`),
/// advanced `index` (`regs[base + 2]`), and targeted `loop_start`. Each
/// iteration executed by this kernel runs `ops` for the current `index` and
/// then advances `index = index.wrapping_add(step)` and `count -= 1`, leaving
/// at least one body iteration for the interpreter to execute at `loop_start`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ForIntKernel {
    /// Base register of the `OP_FORLOOP` control block (`base <= 253`):
    /// `base` = remaining unsigned trip count, `base + 1` = step,
    /// `base + 2` = control index.
    pub(crate) base: u8,
    /// Straight-line body operations; none may write to `base..=base + 2`.
    pub(crate) ops: Box<[KernelOp]>,
}

/// A recognized hot-loop kernel cached on a prototype's [`ProtoLoopCache`].
///
/// Holds no GC values or handles, so prototypes do not need extra tracing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LoopKernel {
    /// Integer numeric `for` loop running straight-line register operations.
    ForInt(ForIntKernel),
    /// Straight-line numeric `for` integer/float arithmetic kernel (#127).
    Arith(Box<arith::ArithKernel>),
    /// Straight-line numeric `for` table-array kernel (#123).
    Array(Box<array::ArrayKernel>),
    /// `while` and `repeat ... until` loop kernel (#124).
    While(Box<whileloop::WhileKernel>),
    /// Straight-line generic `for` (`ipairs`, `pairs`, `next`) kernel (#125).
    Generic(Box<generic::GenericKernel>),
    /// Nested numeric `for` loops over a table array part, folded (#139).
    Nested(Box<nested::NestedKernel>),
}

impl LoopKernel {
    /// Bytes owned on the Rust heap by this kernel, for [`ProtoData::heap_bytes`].
    fn heap_bytes(&self) -> usize {
        match self {
            Self::ForInt(k) => k.ops.len() * size_of::<KernelOp>(),
            Self::Arith(k) => size_of::<arith::ArithKernel>() + k.heap_bytes(),
            Self::Array(k) => size_of::<array::ArrayKernel>() + k.heap_bytes(),
            Self::While(k) => size_of::<whileloop::WhileKernel>() + k.heap_bytes(),
            Self::Generic(k) => size_of::<generic::GenericKernel>() + k.heap_bytes(),
            Self::Nested(k) => size_of::<nested::NestedKernel>() + k.heap_bytes(),
        }
    }
}

/// Cached recognition state of one `(backedge_pc, BackedgeKind)` loop.
#[derive(Debug)]
enum LoopState {
    /// Backedge executions seen so far (`< HOT_THRESHOLD`).
    Counting(u32),
    /// Recognized once and rejected; never re-recognized for this prototype.
    Negative {
        /// Whether this loop is the sole backedge of its kind targeting
        /// `loop_start`, allowing `ProtoLoopCache::skip` to cache it.
        unique_target: bool,
        /// Whether the loop body is a straight-line sealed inner loop whose
        /// exit branch restores `FastState::backedge_trap`.
        sealed: bool,
    },
    /// Recognized and compiled to a kernel.
    Compiled(LoopKernel),
}

impl LoopState {
    fn heap_bytes(&self) -> usize {
        match self {
            Self::Counting(_) | Self::Negative { .. } => 0,
            Self::Compiled(k) => k.heap_bytes(),
        }
    }
}

#[derive(Debug)]
struct LoopEntry {
    pc: u32,
    kind: BackedgeKind,
    /// Consecutive [`ExecOutcome::Reject`]s of a `Compiled` kernel (#125),
    /// and runs that completed no iteration (#158).
    rejects: Cell<u16>,
    /// Whether one of the `rejects` runs completed no iteration (a stall)
    /// rather than failing its entry guard: the loop then backs off instead
    /// of turning negative for good (#158).
    stalled: Cell<bool>,
    /// How often this loop backed off without a completed iteration in
    /// between (#158): sets the interval before its next retry.
    backoff: Cell<u8>,
    /// Whether this [`LoopState::Negative`] entry backed off, so the
    /// prototype's retry resets it to [`LoopState::Counting`] (#158).
    retry: Cell<bool>,
    state: LoopState,
}

#[derive(Debug)]
struct LoopTable {
    /// Total distinct `(backedge_pc, kind)` slots statically present in
    /// `ProtoData::proto.code` (`OP_FORLOOP` counts as 2: `ForInt` + `ForFloat`;
    /// `OP_TFORLOOP` as 1; each backward `OP_JMP` as 1).
    total_backedges: u32,
    /// Number of distinct entries in `entries` currently in [`LoopState::Negative`].
    neg_backedges: u32,
    /// `true` once [`others_statically_negative`] has run. Its answer cannot
    /// turn from `false` to `true` (a loop a recognizer accepts stays
    /// accepted), so it runs at most once per prototype (#142).
    others_checked: bool,
    /// Per-backedge tracking and cache entries.
    entries: Vec<LoopEntry>,
    /// Bytes of the compiled kernels in `entries`, kept up to date where a
    /// kernel is stored or dropped, so [`LoopTable::heap_bytes`] does not sum
    /// them on every backedge (#158).
    kernel_bytes: usize,
}

impl LoopTable {
    fn heap_bytes(&self) -> usize {
        size_of::<Self>() + self.entries.capacity() * size_of::<LoopEntry>() + self.kernel_bytes
    }
}

/// Per-prototype hotness counter and loop-kernel cache stored on [`ProtoData`].
///
/// Each loaded [`LuaProto`](crate::value::LuaProto) owns its own `ProtoData`,
/// so a stale or reloaded prototype never shares cached entries with another
/// prototype. Prototypes with zero loops or a single cold loop perform zero
/// heap allocations.
pub(crate) struct ProtoLoopCache {
    /// Quietness bitfield (#160):
    ///
    /// - [`QUIET_ALL_NEG`]: every static `(backedge_pc, kind)` in this
    ///   prototype has been analyzed and cached as [`LoopState::Negative`], or,
    ///   when the first of them turns negative, [`others_statically_negative`]
    ///   finds that no recognizer accepts any of the others (#142).
    /// - [`QUIET_SEALED`]: from the moment a sealed negative numeric `for` loop
    ///   of this prototype silences `backedge_trap` until a numeric `for` loop
    ///   of this prototype exits through `OP_FORLOOP` (see
    ///   [`is_sealed_inner_loop`]). [`ProtoLoopCache::trap_flag`] then keeps
    ///   the trap disarmed when `threaded.rs` re-enters the frame after a
    ///   slow-path exit inside that body, instead of trapping once per re-entry
    ///   (#129). Left set by an error or yield out of the body, it only delays
    ///   loop recognition in this prototype until its next numeric `for` exit;
    ///   the interpreter still polls `interrupt`.
    /// - [`QUIET_UNPOLLED`]: set alongside [`TRAP_UNPOLLED`] so
    ///   [`ProtoLoopCache::fresh_trap_flag`] tests `quiet != 0` in one byte
    ///   compare.
    quiet: Cell<u8>,
    /// Whether the prototype's code polls `FastState::backedge_trap`:
    /// [`TRAP_UNKNOWN`], [`TRAP_POLLED`] or [`TRAP_UNPOLLED`]. Kept in its own
    /// byte so `rearms_trap` compiles to a single `cmpb $2` without loading
    /// `quiet` (#142, #160).
    trap_backedges: Cell<u8>,
    /// Per-[`BackedgeKind`] inline fast-skip `loop_start` PC (used by the
    /// debug fast interpreter in `execute.rs` and tests):
    /// - [`NO_SKIP`]: slow path needed (counting or compiled kernel present)
    /// - any valid `loop_start`: `loop_start` PC of the most recently hit
    ///   cached negative entry of this kind (when no other backedge of the
    ///   same kind targets `loop_start`)
    skip: [Cell<usize>; 4],
    /// Inline single-loop hotness counter before promoting to `table`:
    /// - `0`: no backedge seen yet
    /// - [`PROBE_PROMOTED_BIT`] set: promoted to `table`
    /// - otherwise: `(kind << 62) | (backedge_pc << 30) | count`
    probe: Cell<u64>,
    /// Lazily allocated per-backedge cache table.
    table: RefCell<Option<Box<LoopTable>>>,
    /// Negative-loop visits left before the loops that backed off
    /// ([`LoopEntry::retry`]) count again; `0` while none waits (#158).
    retry_in: Cell<u32>,
}

impl ProtoLoopCache {
    /// Creates an empty cache with no heap allocations.
    pub(crate) fn new() -> Self {
        Self {
            quiet: Cell::new(0),
            trap_backedges: Cell::new(TRAP_UNKNOWN),
            skip: [const { Cell::new(NO_SKIP) }; 4],
            probe: Cell::new(0),
            table: RefCell::new(None),
            retry_in: Cell::new(0),
        }
    }

    #[inline(always)]
    fn is_all_negative(&self) -> bool {
        self.quiet.get() & QUIET_ALL_NEG != 0
    }

    #[inline(always)]
    fn set_all_negative(&self, v: bool) {
        let q = self.quiet.get();
        self.quiet.set(if v {
            q | QUIET_ALL_NEG
        } else {
            q & !QUIET_ALL_NEG
        });
    }

    #[inline(always)]
    fn set_in_sealed(&self, v: bool) {
        let q = self.quiet.get();
        self.quiet.set(if v {
            q | QUIET_SEALED
        } else {
            q & !QUIET_SEALED
        });
    }

    /// Returns the `AtomicBool` that `threaded.rs` backedges should poll:
    /// `interrupt` directly once every backedge in this prototype is cached
    /// negative, or [`HOTLOOP_WATCH`] while any loop may still count or run a
    /// compiled kernel.
    #[cfg_attr(debug_assertions, allow(dead_code))]
    #[inline(always)]
    pub(crate) fn trap_flag<'a>(&self, interrupt: &'a AtomicBool) -> &'a AtomicBool {
        if self.quiet.get() & (QUIET_ALL_NEG | QUIET_SEALED) != 0 {
            interrupt
        } else {
            &HOTLOOP_WATCH
        }
    }

    /// [`ProtoLoopCache::trap_flag`] for `exec_threaded` entry (#160): puts
    /// `&HOTLOOP_WATCH` behind an out-of-line `#[cold]` helper so the common
    /// quiet `interrupt` path falls straight through without an extra jump.
    #[cfg_attr(debug_assertions, allow(dead_code))]
    #[inline(always)]
    pub(crate) fn entry_trap_flag<'a>(&self, interrupt: &'a AtomicBool) -> &'a AtomicBool {
        if self.quiet.get() & (QUIET_ALL_NEG | QUIET_SEALED) != 0 {
            interrupt
        } else {
            hotloop_watch()
        }
    }

    /// [`ProtoLoopCache::trap_flag`] for `exec_threaded_fresh` (a `cist::FRESH`
    /// call from Rust, which never returns to a Lua caller inside the run):
    /// an unpolled prototype needs no trap and starts with `interrupt` (#160).
    #[cfg_attr(debug_assertions, allow(dead_code))]
    #[inline(always)]
    pub(crate) fn fresh_trap_flag<'a>(&self, interrupt: &'a AtomicBool) -> &'a AtomicBool {
        if self.quiet.get() != 0 {
            interrupt
        } else {
            &HOTLOOP_WATCH
        }
    }

    /// `true` while [`ProtoLoopCache::trap_flag`] is `interrupt`: every
    /// backedge polling the trap is cached negative, or a sealed loop runs.
    /// Never `true` for a prototype without such backedges, whose
    /// `trap_flag` is therefore always [`HOTLOOP_WATCH`] (#142).
    #[cfg_attr(debug_assertions, allow(dead_code))]
    #[inline(always)]
    pub(crate) fn is_quiet(&self) -> bool {
        self.quiet.get() & (QUIET_ALL_NEG | QUIET_SEALED) != 0
    }

    /// [`ProtoLoopCache::trap_flag`] for a numeric `for` loop's exit branch:
    /// leaving the loop ends any sealed-loop silence (#129).
    #[cfg_attr(debug_assertions, allow(dead_code))]
    #[inline(always)]
    pub(crate) fn exit_trap_flag<'a>(&self, interrupt: &'a AtomicBool) -> &'a AtomicBool {
        let q = self.quiet.get() & !QUIET_SEALED;
        self.quiet.set(q);
        if q & (QUIET_ALL_NEG | QUIET_SEALED) != 0 {
            interrupt
        } else {
            &HOTLOOP_WATCH
        }
    }

    /// Counts one visit of a negative loop towards the retry of the loops that
    /// backed off (#158). When the interval runs out they count from zero
    /// again, as a loop seen for the first time does, and the prototype is no
    /// longer quiet.
    #[cold]
    #[inline(never)]
    fn tick_retry(&self) {
        let left = self.retry_in.get().saturating_sub(1);
        self.retry_in.set(left);
        if left != 0 {
            return;
        }
        let Ok(mut table_slot) = self.table.try_borrow_mut() else {
            self.retry_in.set(1);
            return;
        };
        let Some(table) = table_slot.as_deref_mut() else {
            return;
        };
        for entry in &mut table.entries {
            if entry.retry.get() && matches!(entry.state, LoopState::Negative { .. }) {
                entry.retry.set(false);
                entry.rejects.set(0);
                entry.stalled.set(false);
                entry.state = LoopState::Counting(0);
            }
        }
        self.set_all_negative(false);
    }

    /// `false` only for a prototype known to have no backedge that polls
    /// `FastState::backedge_trap` (no `OP_FORLOOP`, no backward `OP_JMP`).
    /// Nothing reads the trap while such a prototype runs, so `threaded.rs`
    /// skips the re-arm from [`ProtoLoopCache::trap_flag`] when it switches
    /// prototypes (#142):
    ///
    /// - a call re-arms only if the callee polls the trap;
    /// - a return re-arms only if the returning function polls it;
    /// - a tail call re-arms if either does.
    ///
    /// This keeps an invariant: while a prototype runs, the trap is its own
    /// `trap_flag`, or [`HOTLOOP_WATCH`], or (for one that does not poll it)
    /// what its nearest caller that polls it needs. A return or a tail call
    /// from a function that polls the trap into one that does not therefore
    /// sets `HOTLOOP_WATCH` (that prototype's `trap_flag`), never another
    /// prototype's `interrupt`, which would stop the caller's loops from
    /// being counted. `HOTLOOP_WATCH` is always safe: in a prototype whose
    /// loops are all negative, the backedge trap handlers silence it again at
    /// the first trap. `exec_threaded` re-initializes the trap on entry.
    #[cfg_attr(debug_assertions, allow(dead_code))]
    #[inline(always)]
    pub(crate) fn rearms_trap(&self) -> bool {
        self.trap_backedges.get() != TRAP_UNPOLLED
    }

    /// Records whether `code` (this prototype's bytecode) has a backedge that
    /// polls `FastState::backedge_trap`, for [`ProtoLoopCache::rearms_trap`].
    /// Called when the prototype enters `State::proto_cache`; scans the code
    /// only the first time, out of line so `execute_from` does not inline the
    /// scan loop (#160).
    #[inline(always)]
    pub(crate) fn classify_backedges(&self, code: &[u32]) {
        if self.trap_backedges.get() == TRAP_UNKNOWN {
            self.classify_backedges_slow(code);
        }
    }

    #[cold]
    #[inline(never)]
    fn classify_backedges_slow(&self, code: &[u32]) {
        let polled = code.iter().any(|&ins| polls_trap(ins));
        if polled {
            self.trap_backedges.set(TRAP_POLLED);
        } else {
            self.trap_backedges.set(TRAP_UNPOLLED);
            self.quiet.set(self.quiet.get() | QUIET_UNPOLLED);
        }
    }

    /// Fast negative-skip check for `OP_TFORLOOP` in `threaded.rs` (#160):
    /// generic `for` loops are never sealed and are not gated by
    /// `QUIET_ALL_NEG`, so a cached negative `TFor` entry is always
    /// `loop_start << 1` (never colliding with odd [`NO_SKIP`]).
    #[cfg_attr(debug_assertions, allow(dead_code))]
    #[inline(always)]
    pub(crate) fn skip_tfor(&self, loop_start: usize) -> bool {
        self.skip[BackedgeKind::TFor as usize].get() == (loop_start << 1)
    }

    /// Fast-path inline check used by `execute.rs` (debug builds) and tests. A
    /// trap-polled backedge (any kind but `TFor`) of an all-negative prototype
    /// is skipped even without a cached entry, since
    /// [`others_statically_negative`] sets the flag before the other loops
    /// have entries.
    #[inline(always)]
    pub(crate) fn should_skip(&self, loop_start: usize, kind: BackedgeKind) -> bool {
        self.check_negative_skip(loop_start, kind) != 0
            || (kind != BackedgeKind::TFor && self.is_all_negative())
    }

    /// Fast negative-cache probe used inside `threaded.rs` trap helpers before
    /// entering [`on_backedge`].
    ///
    /// Returns:
    /// - `0`: miss (must enter [`on_backedge`])
    /// - `1`: cached negative (skip without silencing `backedge_trap`)
    /// - `2`: cached negative and sealed (skip and silence `backedge_trap`)
    #[inline(always)]
    pub(crate) fn check_negative_skip(&self, loop_start: usize, kind: BackedgeKind) -> u8 {
        let entry = self.skip[kind as usize].get();
        if entry == NO_SKIP {
            return 0;
        }
        if (entry >> 1) == loop_start {
            let sealed = entry & 1;
            if sealed != 0 {
                self.set_in_sealed(true);
            }
            1 + sealed as u8
        } else {
            0
        }
    }

    /// Number of loops in this prototype with a compiled kernel (tests only).
    #[cfg(test)]
    pub(crate) fn compiled_loops(&self) -> usize {
        self.table.borrow().as_ref().map_or(0, |table| {
            table
                .entries
                .iter()
                .filter(|e| matches!(e.state, LoopState::Compiled(_)))
                .count()
        })
    }

    /// Number of loops in this prototype that reached the backedge trap
    /// often enough to get an entry (tests only).
    #[cfg(test)]
    pub(crate) fn tracked_loops(&self) -> usize {
        self.table
            .borrow()
            .as_ref()
            .map_or(0, |table| table.entries.len())
    }

    /// Bytes owned outside `ProtoData` itself, for [`ProtoData::heap_bytes`]
    /// and GC accounting.
    pub(crate) fn heap_bytes(&self) -> usize {
        self.table
            .borrow()
            .as_ref()
            .map_or(0, |table| table.heap_bytes())
    }

    /// Updates the fast-skip `loop_start` for `kind` using precomputed
    /// `unique_target` and `sealed` flags.
    fn record_negative_skip(
        &self,
        kind: BackedgeKind,
        loop_start: usize,
        unique_target: bool,
        sealed: bool,
    ) {
        if sealed {
            self.set_in_sealed(true);
        }
        if unique_target && loop_start < (NO_SKIP >> 1) {
            self.skip[kind as usize].set((loop_start << 1) | usize::from(sealed));
        }
    }
}

impl fmt::Debug for ProtoLoopCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProtoLoopCache")
            .field(
                "skip",
                &[
                    self.skip[0].get(),
                    self.skip[1].get(),
                    self.skip[2].get(),
                    self.skip[3].get(),
                ],
            )
            .field("promoted", &(self.probe.get() & PROBE_PROMOTED_BIT != 0))
            .field("heap_bytes", &self.heap_bytes())
            .finish()
    }
}

/// Counts the total number of backedge instructions tracked via
/// `FastState::backedge_trap` in `code` (`OP_FORLOOP` and backward `OP_JMP`).
/// `OP_TFORLOOP` uses [`ProtoLoopCache::should_skip`] directly and is not
/// gated by `all_negative`.
fn count_total_backedges(code: &[u32]) -> u32 {
    code.iter().map(|&ins| u32::from(polls_trap(ins))).sum()
}

/// Returns `true` if `ins` is a backedge that polls `FastState::backedge_trap`
/// in `threaded.rs`: `OP_FORLOOP` or a backward `OP_JMP`.
#[inline(always)]
fn polls_trap(ins: u32) -> bool {
    use crate::compile::opcodes::op;
    match (ins & 0x7f) as u8 {
        op::ForLoop => true,
        op::Jmp => arg_sj(ins) < 0,
        _ => false,
    }
}

/// Returns `true` if no recognizer accepts any backedge of `code` that polls
/// `FastState::backedge_trap`, other than the one ending at `done_pc` (just
/// cached [`LoopState::Negative`] for both numeric kinds, or as
/// [`BackedgeKind::Jump`]) and those `entries` already hold as negative:
/// neither numeric kind of an `OP_FORLOOP`, nor a backward `OP_JMP` as
/// [`BackedgeKind::Jump`].
///
/// Recognition reads only the bytecode and the constants, so these loops
/// would all end up negative once hot. Deciding it when the prototype's first
/// loop turns negative makes the prototype [`all_negative`]
/// (`ProtoLoopCache::all_negative`) before its other loops have run, so
/// [`ProtoLoopCache::trap_flag`] silences the trap at once instead of after
/// each of them has been counted to [`HOT_THRESHOLD`] (#142). A prototype
/// whose loops compile never runs this. Stops at the first loop a recognizer
/// accepts; a backedge whose target is out of range counts as not negative.
#[cold]
#[inline(never)]
fn others_statically_negative(
    code: &[u32],
    constants: &[Value],
    done_pc: usize,
    entries: &[LoopEntry],
) -> bool {
    use crate::compile::opcodes::op;
    for (idx, &instr) in code.iter().enumerate() {
        let backedge_pc = idx + 1;
        if backedge_pc == done_pc || !polls_trap(instr) {
            continue;
        }
        let (loop_start, kinds): (Option<usize>, &[BackedgeKind]) =
            if (instr & 0x7f) as u8 == op::ForLoop {
                (
                    backedge_pc.checked_sub(arg_bx(instr) as usize),
                    &[BackedgeKind::ForInt, BackedgeKind::ForFloat],
                )
            } else {
                (
                    backedge_pc.checked_add_signed(arg_sj(instr) as isize),
                    &[BackedgeKind::Jump],
                )
            };
        let Some(loop_start) = loop_start else {
            return false;
        };
        for &kind in kinds {
            let cached_negative = entries.iter().any(|e| {
                e.pc as usize == backedge_pc
                    && e.kind == kind
                    && matches!(e.state, LoopState::Negative { .. })
            });
            if cached_negative {
                continue;
            }
            if backedge_pc_from_start(kind, code, loop_start, instr) != Some(backedge_pc) {
                return false;
            }
            let ctx = RecognizeCtx {
                kind,
                code,
                constants,
                backedge_pc,
                loop_start,
                instr,
            };
            if recognize(&ctx).is_some() {
                return false;
            }
        }
    }
    true
}

/// Returns `true` if `code[loop_start..backedge_pc - 1]` is an inner loop
/// body with no calls, returns, nested loops, or jumps that leave the body,
/// for a loop kind (`ForInt`, `ForFloat`) whose exit branch explicitly
/// restores `FastState::backedge_trap`.
///
/// Forward `OP_JMP`s whose target stays inside the body, up to and including
/// the `OP_FORLOOP` itself (`if`/`elseif` exits, `goto continue`), are
/// allowed: they cannot reach another backedge. Backward jumps (`while` and
/// `repeat` loops) and jumps past the `OP_FORLOOP` (`break`, `goto` out of
/// the loop) unseal it (#129).
///
/// When `true` and this loop is cached [`LoopState::Negative`], `threaded.rs`
/// can safely point `backedge_trap` directly at `ctx.interrupt` for the
/// remainder of the loop's iterations: execution cannot reach any other loop
/// inside `exec_threaded` without first passing through this loop's exit branch
/// (or bailing out to `State::execute`, which re-initializes `backedge_trap`).
fn is_sealed_inner_loop(
    kind: BackedgeKind,
    code: &[u32],
    loop_start: usize,
    backedge_pc: usize,
) -> bool {
    use crate::compile::opcodes::op;
    if !matches!(kind, BackedgeKind::ForInt | BackedgeKind::ForFloat) {
        return false;
    }
    if backedge_pc == 0 || loop_start >= backedge_pc || backedge_pc > code.len() {
        return false;
    }
    let forloop_idx = backedge_pc - 1;
    for (idx, &ins) in code.iter().enumerate().take(forloop_idx).skip(loop_start) {
        match (ins & 0x7f) as u8 {
            op::Jmp => {
                let sj = arg_sj(ins);
                let stays_inside = sj >= 0
                    && (idx + 1)
                        .checked_add_signed(sj as isize)
                        .is_some_and(|target| target <= forloop_idx);
                if !stays_inside {
                    return false;
                }
            }
            op::Call
            | op::TailCall
            | op::Return
            | op::Return0
            | op::Return1
            | op::ForLoop
            | op::ForPrep
            | op::TForLoop
            | op::TForPrep
            | op::TForCall => return false,
            _ => {}
        }
    }
    true
}

/// Reconstructs the validated `backedge_pc` (1 past the backedge instruction)
/// from `loop_start` (`next_pc`) and the raw backedge instruction `instr`.
fn backedge_pc_from_start(
    kind: BackedgeKind,
    code: &[u32],
    loop_start: usize,
    instr: u32,
) -> Option<usize> {
    let backedge_pc = match kind {
        BackedgeKind::ForInt | BackedgeKind::ForFloat | BackedgeKind::TFor => {
            let bx = arg_bx(instr) as usize;
            if bx == 0 {
                return None;
            }
            loop_start.checked_add(bx)?
        }
        BackedgeKind::Jump => {
            let sj = arg_sj(instr);
            if sj >= 0 {
                return None;
            }
            loop_start.checked_add(sj.unsigned_abs() as usize)?
        }
    };
    if backedge_pc == 0 || backedge_pc > code.len() || loop_start >= backedge_pc {
        return None;
    }
    Some(backedge_pc)
}

/// Returns `true` if no other backedge of `kind` in `code` jumps to `loop_start`.
fn has_unique_target(
    kind: BackedgeKind,
    loop_start: usize,
    backedge_pc: usize,
    code: &[u32],
) -> bool {
    use crate::compile::opcodes::op;
    for (idx, &ins) in code.iter().enumerate() {
        let pc = idx + 1;
        if pc == backedge_pc {
            continue;
        }
        let target = match (kind, (ins & 0x7f) as u8) {
            (BackedgeKind::ForInt | BackedgeKind::ForFloat, op::ForLoop)
            | (BackedgeKind::TFor, op::TForLoop) => {
                let bx = arg_bx(ins) as usize;
                (bx > 0).then(|| pc.checked_sub(bx)).flatten()
            }
            (BackedgeKind::Jump, op::Jmp) => {
                let sj = arg_sj(ins);
                (sj < 0)
                    .then(|| pc.checked_add_signed(sj as isize))
                    .flatten()
            }
            _ => None,
        };
        if target == Some(loop_start) {
            return false;
        }
    }
    true
}

/// Cold entry point called from interpreter backedges after advancing the
/// backedge and computing `loop_start` (`next_pc`).
///
/// Takes 6 register arguments (packing `(kind, instr)` via [`pack_kind_instr`])
/// and returns a packed `u64` (decoded via [`unpack_outcome`] /
/// [`unpack_silence`]) so `threaded.rs` trap helpers allocate no stack slots
/// and preserve sibling tail calls to `dispatch`.
#[cold]
#[inline(never)]
pub(crate) fn on_backedge(
    data: &ProtoData,
    kind_instr: u64,
    loop_start: usize,
    regs: &mut [Value; 256],
    heap: &mut Heap,
    interrupt: &AtomicBool,
) -> u64 {
    on_backedge_with_env(data, kind_instr, loop_start, regs, heap, interrupt, None)
}

/// Cold backedge entry point with optional [`BackedgeEnv`] for upvalue and
/// metatable-flag resolution.
#[cold]
#[inline(never)]
pub(crate) fn on_backedge_with_env(
    data: &ProtoData,
    kind_instr: u64,
    loop_start: usize,
    regs: &mut [Value; 256],
    heap: &mut Heap,
    interrupt: &AtomicBool,
    env: Option<&BackedgeEnv<'_>>,
) -> u64 {
    let kind = BackedgeKind::from_u8((kind_instr >> 32) as u8);
    let instr = kind_instr as u32;
    let continue_watch = pack_result(ExecOutcome::Continue, false);
    #[cfg(test)]
    if heap.hotloops_off {
        return continue_watch;
    }
    let code = &data.proto.code[..];
    let Some(backedge_pc) = backedge_pc_from_start(kind, code, loop_start, instr) else {
        return continue_watch;
    };
    let cache = &data.hotloops;
    let p = cache.probe.get();

    // Fast inline counting path before any heap allocation.
    if p & PROBE_PROMOTED_BIT == 0 {
        if backedge_pc > 0 && (backedge_pc as u64) <= PROBE_PC_MASK {
            if p == 0 {
                let packed = ((kind as u64) << 62) | ((backedge_pc as u64) << 30) | 1;
                cache.probe.set(packed);
                return continue_watch;
            }
            let p_kind = BackedgeKind::from_u8((p >> 62) as u8);
            let p_pc = ((p >> 30) & PROBE_PC_MASK) as usize;
            let p_count = (p & PROBE_COUNT_MASK) as u32;
            if p_kind == kind && p_pc == backedge_pc && p_count + 1 < HOT_THRESHOLD {
                cache.probe.set(
                    ((kind as u64) << 62) | ((backedge_pc as u64) << 30) | u64::from(p_count + 1),
                );
                return continue_watch;
            }
        }
        // Either this loop reached HOT_THRESHOLD, a second distinct backedge
        // was encountered, or PC exceeded 31 bits: promote to LoopTable.
        if !promote_probe(data, heap) {
            return continue_watch;
        }
    }

    let Ok(pc_u32) = u32::try_from(backedge_pc) else {
        return continue_watch;
    };

    // Phase 1: look up or advance state (mutable borrow dropped before execution).
    let mut needs_exec_idx: Option<usize> = None;
    let mut silence = false;
    let mut retry_tick = false;
    {
        let before_bytes = cache.heap_bytes();
        let mut table_slot = cache.table.borrow_mut();
        let Some(table) = table_slot.as_deref_mut() else {
            return continue_watch;
        };

        let existing = table
            .entries
            .iter()
            .position(|e| e.pc == pc_u32 && e.kind == kind);

        let idx = match existing {
            Some(idx) => idx,
            // A loop first seen after `others_statically_negative` found
            // every loop negative needs no entry: silence at once (#142).
            None if kind != BackedgeKind::TFor && cache.is_all_negative() => {
                return pack_result(ExecOutcome::Continue, true);
            }
            None => {
                if table.entries.len() == table.entries.capacity() {
                    let growth = ENTRIES_GROW_STEP * size_of::<LoopEntry>();
                    if !heap.has_headroom(growth) {
                        return continue_watch;
                    }
                    table.entries.reserve_exact(ENTRIES_GROW_STEP);
                }
                table.entries.push(LoopEntry {
                    pc: pc_u32,
                    kind,
                    rejects: Cell::new(0),
                    stalled: Cell::new(false),
                    backoff: Cell::new(0),
                    retry: Cell::new(false),
                    state: LoopState::Counting(0),
                });
                table.entries.len() - 1
            }
        };

        let retry = table.entries[idx].retry.get();
        match &mut table.entries[idx].state {
            LoopState::Compiled(_) => {
                needs_exec_idx = Some(idx);
            }
            LoopState::Negative {
                unique_target,
                sealed,
            } => {
                // A loop that backed off takes no fast skip, so each of its
                // runs comes here and counts towards its retry (#158).
                let unique_target = *unique_target && !retry;
                let sealed = *sealed;
                cache.record_negative_skip(kind, loop_start, unique_target, sealed);
                silence = cache.is_all_negative() || sealed;
                retry_tick = cache.retry_in.get() != 0;
            }
            LoopState::Counting(count) => {
                *count += 1;
                // An outer loop whose iterations each run a whole inner loop
                // is worth folding at its first backedge (#139); other loops
                // wait for `HOT_THRESHOLD`.
                let eager = kind == BackedgeKind::ForInt && *count == 1;
                if *count >= HOT_THRESHOLD || eager {
                    let ctx = RecognizeCtx {
                        kind,
                        code,
                        constants: &data.constants,
                        backedge_pc,
                        loop_start,
                        instr,
                    };
                    let recognized = if *count >= HOT_THRESHOLD {
                        recognize(&ctx)
                    } else {
                        nested::recognize(&ctx)
                    };
                    match recognized {
                        Some(kernel) => {
                            let kbytes = kernel.heap_bytes();
                            if heap.has_headroom(kbytes) {
                                table.entries[idx].state = LoopState::Compiled(kernel);
                                table.kernel_bytes += kbytes;
                                needs_exec_idx = Some(idx);
                            } else {
                                // Respect memory_limit: keep counting without caching.
                                *count = HOT_THRESHOLD - 1;
                            }
                        }
                        // Not a nested loop: keep counting to `HOT_THRESHOLD`.
                        None if *count < HOT_THRESHOLD => {}
                        None => {
                            let unique_target =
                                has_unique_target(kind, loop_start, backedge_pc, code);
                            let sealed = is_sealed_inner_loop(kind, code, loop_start, backedge_pc);
                            table.entries[idx].state = LoopState::Negative {
                                unique_target,
                                sealed,
                            };
                            // For OP_FORLOOP, only count this PC toward
                            // `all_negative` when the twin numeric kind
                            // (ForFloat/ForInt) is also statically rejected,
                            // so a polymorphic loop called first with floats
                            // still recognizes integer calls later.
                            let fully_negative_pc = match kind {
                                BackedgeKind::ForInt | BackedgeKind::ForFloat => {
                                    let twin = if kind == BackedgeKind::ForInt {
                                        BackedgeKind::ForFloat
                                    } else {
                                        BackedgeKind::ForInt
                                    };
                                    let twin_already_neg = table.entries.iter().any(|e| {
                                        e.pc == pc_u32
                                            && e.kind == twin
                                            && matches!(e.state, LoopState::Negative { .. })
                                    });
                                    !twin_already_neg
                                        && recognize(&RecognizeCtx { kind: twin, ..ctx }).is_none()
                                }
                                BackedgeKind::Jump => true,
                                BackedgeKind::TFor => false,
                            };
                            if fully_negative_pc {
                                table.neg_backedges += 1;
                                let all = table.total_backedges > 0
                                    && table.neg_backedges >= table.total_backedges;
                                if all
                                    || (!core::mem::replace(&mut table.others_checked, true)
                                        && others_statically_negative(
                                            code,
                                            &data.constants,
                                            backedge_pc,
                                            &table.entries,
                                        ))
                                {
                                    cache.set_all_negative(true);
                                }
                            }
                            cache.record_negative_skip(kind, loop_start, unique_target, sealed);
                            silence = cache.is_all_negative() || sealed;
                        }
                    }
                }
            }
        }

        let after_bytes = table.heap_bytes();
        if after_bytes > before_bytes {
            heap.account_alloc(after_bytes - before_bytes);
        }
    }
    if retry_tick {
        cache.tick_retry();
    }

    // Phase 2: execute compiled kernel under an immutable borrow of the table.
    let Some(idx) = needs_exec_idx else {
        return pack_result(ExecOutcome::Continue, silence);
    };
    let table_slot = cache.table.borrow();
    let Some(table) = table_slot.as_deref() else {
        return continue_watch;
    };
    let LoopState::Compiled(kernel) = &table.entries[idx].state else {
        return continue_watch;
    };
    let mut exec_ctx = ExecCtx {
        regs,
        constants: &data.constants,
        heap,
        interrupt,
    };
    let (outcome, stalled) = run_kernel(
        kernel,
        &mut exec_ctx,
        env,
        kind,
        instr,
        data.proto.maxstacksize,
    );
    let entry = &table.entries[idx];
    if outcome != ExecOutcome::Reject && !stalled {
        entry.rejects.set(0);
        entry.stalled.set(false);
        entry.backoff.set(0);
        return pack_result(outcome, false);
    }
    if stalled {
        entry.stalled.set(true);
    }
    let rejects = entry.rejects.get() + 1;
    if rejects < REJECT_LIMIT {
        entry.rejects.set(rejects);
        return continue_watch;
    }
    let back_off = entry.stalled.get();
    drop(table_slot);
    pack_result(
        ExecOutcome::Continue,
        demote_rejected(data, heap, idx, kind, loop_start, backedge_pc, back_off),
    )
}

/// Runs a compiled kernel and reports whether it stalled: returned
/// [`ExecOutcome::Continue`] without completing an iteration (#158), for
/// example because the loop body reaches a metamethod. A kernel commits whole
/// iterations only, so such a run leaves the loop's registers as they were,
/// and one that completed an iteration advanced the loop's control registers
/// (numeric and generic `for`). A backward `OP_JMP` loop has no control
/// registers, so the frame's first 32 registers stand in for them; a larger
/// frame is never reported as stalled. A float that a run rewrote with the
/// same bits, or a loop whose only progress is in tables, reads as a stall:
/// the loop then backs off for a while and is tried again.
#[inline(always)]
fn run_kernel(
    kernel: &LoopKernel,
    ctx: &mut ExecCtx<'_>,
    env: Option<&BackedgeEnv<'_>>,
    kind: BackedgeKind,
    instr: u32,
    max_stack: u8,
) -> (ExecOutcome, bool) {
    const WINDOW: usize = 32;
    match kind {
        BackedgeKind::ForInt | BackedgeKind::ForFloat | BackedgeKind::TFor => {
            let a = arg_a(instr) as usize;
            if a + 4 > 256 {
                return (execute_kernel_with_env(kernel, ctx, env), false);
            }
            if !loop_has_work(kind, &ctx.regs[a..a + 3]) {
                return (execute_kernel_with_env(kernel, ctx, env), false);
            }
            let mut before = [Value::Nil; 4];
            before.copy_from_slice(&ctx.regs[a..a + 4]);
            let outcome = execute_kernel_with_env(kernel, ctx, env);
            let stalled =
                outcome == ExecOutcome::Continue && same_values(&before, &ctx.regs[a..a + 4]);
            (outcome, stalled)
        }
        BackedgeKind::Jump => {
            let n = usize::from(max_stack);
            if n > WINDOW {
                return (execute_kernel_with_env(kernel, ctx, env), false);
            }
            let mut before = [Value::Nil; WINDOW];
            before[..n].copy_from_slice(&ctx.regs[..n]);
            let outcome = execute_kernel_with_env(kernel, ctx, env);
            let stalled =
                outcome == ExecOutcome::Continue && same_values(&before[..n], &ctx.regs[..n]);
            (outcome, stalled)
        }
    }
}

/// Whether a numeric `for` loop (`regs` = its count or limit, step and
/// control registers) has at least [`STALL_MIN_LEFT`] iterations left, so a
/// kernel run that completes none stalled rather than left the loop's last
/// iterations to the interpreter, as kernels do (`exec_for_int` never runs
/// the final one). Always `true` for a generic `for`.
fn loop_has_work(kind: BackedgeKind, regs: &[Value]) -> bool {
    match (kind, regs) {
        (BackedgeKind::ForInt, [Value::Integer(count), ..]) => *count >= STALL_MIN_LEFT as i64,
        (BackedgeKind::ForFloat, [Value::Float(limit), Value::Float(step), Value::Float(idx)]) => {
            *step != 0.0 && (limit - idx) / step >= STALL_MIN_LEFT as f64
        }
        (BackedgeKind::TFor, _) => true,
        _ => false,
    }
}

/// Iterations a numeric `for` loop must have left for a kernel run that
/// completes none of them to count as a stall (#158).
const STALL_MIN_LEFT: u32 = 4;

/// Whether `a` and `b` hold the same values bit for bit (floats by their
/// bits, objects by handle).
fn same_values(a: &[Value], b: &[Value]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(&x, &y)| match (x, y) {
            (Value::Nil, Value::Nil) => true,
            (Value::Boolean(p), Value::Boolean(q)) => p == q,
            (Value::Integer(p), Value::Integer(q)) => p == q,
            (Value::Float(p), Value::Float(q)) => p.to_bits() == q.to_bits(),
            (Value::LightUserdata(p), Value::LightUserdata(q)) => p == q,
            (Value::String(p), Value::String(q)) => p == q,
            (Value::Table(p), Value::Table(q)) => p == q,
            (Value::LuaFunction(p), Value::LuaFunction(q)) => p == q,
            (Value::RustFunction(p), Value::RustFunction(q)) => p == q,
            (Value::Userdata(p), Value::Userdata(q)) => p == q,
            (Value::Thread(p), Value::Thread(q)) => p == q,
            _ => false,
        })
}

/// Demotes the compiled loop at `entries[idx]` to [`LoopState::Negative`]
/// after [`REJECT_LIMIT`] consecutive entry-guard rejects or runs that
/// completed no iteration, frees its kernel from the heap accounting, and
/// returns the `silence` hint exactly as a statically rejected loop would.
/// With `back_off` (one of those runs stalled, #158) the loop counts again
/// after the prototype's retry interval ([`RETRY_BASE`]), which doubles with
/// each back-off of the loop; otherwise it stays negative.
#[cold]
#[inline(never)]
fn demote_rejected(
    data: &ProtoData,
    heap: &mut Heap,
    idx: usize,
    kind: BackedgeKind,
    loop_start: usize,
    backedge_pc: usize,
    back_off: bool,
) -> bool {
    let cache = &data.hotloops;
    let code = &data.proto.code[..];
    let mut table_slot = cache.table.borrow_mut();
    let Some(table) = table_slot.as_deref_mut() else {
        return false;
    };
    let unique_target = has_unique_target(kind, loop_start, backedge_pc, code);
    let sealed = is_sealed_inner_loop(kind, code, loop_start, backedge_pc);
    let freed = table.entries[idx].state.heap_bytes();
    table.kernel_bytes = table.kernel_bytes.saturating_sub(freed);
    let entry = &mut table.entries[idx];
    entry.state = LoopState::Negative {
        unique_target,
        sealed,
    };
    entry.rejects.set(0);
    entry.stalled.set(false);
    if back_off {
        let level = entry.backoff.get();
        entry.backoff.set((level + 1).min(RETRY_MAX_LEVEL));
        entry.retry.set(true);
        cache.retry_in.set(RETRY_BASE << level);
    }
    heap.account_free(freed);
    drop(table_slot);
    // A loop that backs off takes no fast skip, so its later runs count
    // towards its retry (#158).
    cache.record_negative_skip(kind, loop_start, unique_target && !back_off, sealed);
    cache.is_all_negative() || sealed
}

/// Lazily allocates [`LoopTable`] for `data.hotloops`, migrating any inline
/// probe count into it and accounting the new bytes with `heap`. Returns
/// `false` if the heap has no headroom under `memory_limit`.
fn promote_probe(data: &ProtoData, heap: &mut Heap) -> bool {
    let cache = &data.hotloops;
    let est = size_of::<LoopTable>() + ENTRIES_GROW_STEP * size_of::<LoopEntry>();
    if !heap.has_headroom(est) {
        return false;
    }

    let p = cache.probe.get();
    let mut entries = Vec::new();
    entries.reserve_exact(ENTRIES_GROW_STEP);
    if p != 0 && (p & PROBE_PROMOTED_BIT == 0) {
        let p_kind = BackedgeKind::from_u8((p >> 62) as u8);
        let p_pc = ((p >> 30) & PROBE_PC_MASK) as u32;
        let p_count = (p & PROBE_COUNT_MASK) as u32;
        entries.push(LoopEntry {
            pc: p_pc,
            kind: p_kind,
            rejects: Cell::new(0),
            stalled: Cell::new(false),
            backoff: Cell::new(0),
            retry: Cell::new(false),
            state: LoopState::Counting(p_count),
        });
    }
    let table = Box::new(LoopTable {
        total_backedges: count_total_backedges(&data.proto.code),
        neg_backedges: 0,
        others_checked: false,
        entries,
        kernel_bytes: 0,
    });
    let bytes = table.heap_bytes();
    *cache.table.borrow_mut() = Some(table);
    cache.probe.set(PROBE_PROMOTED_BIT);
    heap.account_alloc(bytes);
    true
}

/// Dispatches a hot backedge to the shape recognizers for its [`BackedgeKind`].
fn recognize(ctx: &RecognizeCtx<'_>) -> Option<LoopKernel> {
    match ctx.kind {
        BackedgeKind::ForInt => arith::recognize(ctx)
            .or_else(|| array::recognize(ctx))
            .or_else(|| recognize_int_add_reduce(ctx))
            .or_else(|| nested::recognize(ctx)),
        BackedgeKind::ForFloat => arith::recognize(ctx),
        BackedgeKind::TFor => generic::recognize(ctx),
        BackedgeKind::Jump => whileloop::recognize(ctx),
    }
}

/// Recognizes the #117 integer reduction idiom (`sum = sum + i` or
/// `sum = i + sum`) at an integer `OP_FORLOOP` backedge and emits a
/// [`LoopKernel::ForInt`] containing a single [`KernelOp::AddInt`].
fn recognize_int_add_reduce(ctx: &RecognizeCtx<'_>) -> Option<LoopKernel> {
    if ctx.kind != BackedgeKind::ForInt {
        return None;
    }
    let body = &ctx.code[ctx.loop_start..ctx.backedge_pc - 1];
    if body.len() != 2 {
        return None;
    }
    let base = arg_a(ctx.instr) as u8;
    if base > 253 {
        return None;
    }
    let add = body[0];
    let mm = body[1];
    if get_opcode(add) != OpCode::Add || get_opcode(mm) != OpCode::MmBin {
        return None;
    }
    let dest = arg_a(add) as u8;
    if dest >= base {
        return None;
    }
    let b = arg_b(add) as u8;
    let c = arg_c(add) as u8;
    let idx_reg = base + 2;
    if !((b == dest && c == idx_reg) || (b == idx_reg && c == dest)) {
        return None;
    }
    Some(LoopKernel::ForInt(ForIntKernel {
        base,
        ops: Box::from([KernelOp::AddInt {
            dst: dest,
            lhs: b,
            rhs: c,
        }]),
    }))
}

/// Executes a cached [`LoopKernel`] under the side-exit contract.
///
/// Never allocates, never reaches a GC safe point, commits whole iterations
/// only, leaves registers/PC exact for interpreter resumption, and checks
/// `ctx.interrupt` before every batch of at most [`BATCH_LIMIT`] iterations.
pub(crate) fn execute_kernel(kernel: &LoopKernel, ctx: &mut ExecCtx<'_>) -> ExecOutcome {
    execute_kernel_with_env(kernel, ctx, None)
}

pub(crate) fn execute_kernel_with_env(
    kernel: &LoopKernel,
    ctx: &mut ExecCtx<'_>,
    env: Option<&BackedgeEnv<'_>>,
) -> ExecOutcome {
    if ctx.interrupt.load(Ordering::Relaxed) {
        return ExecOutcome::Continue;
    }
    match kernel {
        LoopKernel::ForInt(k) => exec_for_int(k, ctx),
        LoopKernel::Arith(k) => arith::execute(k, ctx),
        LoopKernel::Array(k) => array::execute(k, ctx, env),
        LoopKernel::While(k) => whileloop::execute(k, ctx),
        LoopKernel::Generic(k) => generic::execute(k, ctx, env),
        LoopKernel::Nested(k) => nested::execute(k, ctx, env),
    }
}

fn exec_for_int(kernel: &ForIntKernel, ctx: &mut ExecCtx<'_>) -> ExecOutcome {
    let base = usize::from(kernel.base);
    if base > 253 {
        return ExecOutcome::Continue;
    }
    let (Value::Integer(count), Value::Integer(step), Value::Integer(index)) =
        (ctx.regs[base], ctx.regs[base + 1], ctx.regs[base + 2])
    else {
        return ExecOutcome::Continue;
    };
    let remaining = count as u64;
    // `OP_FORLOOP` already advanced `index` for the upcoming iteration, so
    // `remaining` future backedges follow it. Execute up to `min(remaining,
    // BATCH_LIMIT)` complete iterations, leaving at least the current
    // iteration's successor for normal dispatch at `loop_start`.
    if remaining == 0 {
        return ExecOutcome::Continue;
    }
    let batch = remaining.min(BATCH_LIMIT);

    // Fast path for a single-op `acc = acc + index` reduction (#117): keeping
    // the accumulator and index in scalar locals lets LLVM fold the batch into
    // closed-form integer arithmetic.
    if let [KernelOp::AddInt { dst, lhs, rhs }] = kernel.ops.as_ref() {
        let idx_reg = kernel.base + 2;
        if *dst < kernel.base
            && ((*dst == *lhs && *rhs == idx_reg) || (*dst == *rhs && *lhs == idx_reg))
        {
            let Value::Integer(sum) = ctx.regs[usize::from(*dst)] else {
                return ExecOutcome::Continue;
            };
            let result = sum_batch(sum, index, step, batch);
            ctx.regs[usize::from(*dst)] = Value::Integer(result);
            ctx.regs[base] = Value::Integer((remaining - batch) as i64);
            ctx.regs[base + 2] =
                Value::Integer(index.wrapping_add(step.wrapping_mul(batch as i64)));
            return ExecOutcome::Continue;
        }
    }

    // General multi-op integer register-IR path: prove every read operand is
    // `Value::Integer` across all iterations before mutating any register,
    // guaranteeing whole-iteration commit with zero partial side effects.
    if !validate_for_int_ops(kernel, ctx.regs) {
        return ExecOutcome::Continue;
    }

    let mut cur_index = index;
    for _ in 0..batch {
        for &op in &kernel.ops {
            match op {
                KernelOp::AddInt { dst, lhs, rhs } => {
                    let (Value::Integer(a), Value::Integer(b)) =
                        (ctx.regs[usize::from(lhs)], ctx.regs[usize::from(rhs)])
                    else {
                        unreachable!("validated before batch")
                    };
                    ctx.regs[usize::from(dst)] = Value::Integer(a.wrapping_add(b));
                }
                KernelOp::SubInt { dst, lhs, rhs } => {
                    let (Value::Integer(a), Value::Integer(b)) =
                        (ctx.regs[usize::from(lhs)], ctx.regs[usize::from(rhs)])
                    else {
                        unreachable!("validated before batch")
                    };
                    ctx.regs[usize::from(dst)] = Value::Integer(a.wrapping_sub(b));
                }
                KernelOp::MulInt { dst, lhs, rhs } => {
                    let (Value::Integer(a), Value::Integer(b)) =
                        (ctx.regs[usize::from(lhs)], ctx.regs[usize::from(rhs)])
                    else {
                        unreachable!("validated before batch")
                    };
                    ctx.regs[usize::from(dst)] = Value::Integer(a.wrapping_mul(b));
                }
                KernelOp::AddIntImm { dst, lhs, imm } => {
                    let Value::Integer(a) = ctx.regs[usize::from(lhs)] else {
                        unreachable!("validated before batch")
                    };
                    ctx.regs[usize::from(dst)] = Value::Integer(a.wrapping_add(i64::from(imm)));
                }
                KernelOp::MoveInt { dst, src } => {
                    ctx.regs[usize::from(dst)] = ctx.regs[usize::from(src)];
                }
            }
        }
        cur_index = cur_index.wrapping_add(step);
        ctx.regs[base + 2] = Value::Integer(cur_index);
    }
    ctx.regs[base] = Value::Integer((remaining - batch) as i64);
    ExecOutcome::Continue
}

/// Validates that no op writes to the `FORLOOP` control registers `base..=base+2`
/// and that every register read by every op is guaranteed to hold `Value::Integer`
/// on every iteration of the batch.
fn validate_for_int_ops(kernel: &ForIntKernel, regs: &[Value; 256]) -> bool {
    if kernel.ops.is_empty() {
        return false;
    }
    let base = kernel.base;
    let is_ctrl = |r: u8| r >= base && r <= base + 2;

    // Track which registers are known to hold `Value::Integer` using a 256-bit mask.
    let mut known_int = [0u64; 4];
    let set_bit = |bits: &mut [u64; 4], r: u8| {
        bits[usize::from(r >> 6)] |= 1u64 << (r & 63);
    };
    let has_bit =
        |bits: &[u64; 4], r: u8| -> bool { (bits[usize::from(r >> 6)] & (1u64 << (r & 63))) != 0 };

    // Seed with registers currently holding integers that are referenced by ops.
    set_bit(&mut known_int, base + 2);
    for &op in &kernel.ops {
        let srcs: &[u8] = match op {
            KernelOp::AddInt { lhs, rhs, .. }
            | KernelOp::SubInt { lhs, rhs, .. }
            | KernelOp::MulInt { lhs, rhs, .. } => &[lhs, rhs],
            KernelOp::AddIntImm { lhs, .. } => &[lhs],
            KernelOp::MoveInt { src, .. } => &[src],
        };
        for &r in srcs {
            if matches!(regs[usize::from(r)], Value::Integer(_)) {
                set_bit(&mut known_int, r);
            }
        }
    }

    // Abstractly execute one pass: every op must see integer operands, and its
    // destination becomes known integer (so later iterations are strictly at
    // least as integer-typed as the first).
    for &op in &kernel.ops {
        let dst = match op {
            KernelOp::AddInt { dst, lhs, rhs }
            | KernelOp::SubInt { dst, lhs, rhs }
            | KernelOp::MulInt { dst, lhs, rhs } => {
                if !has_bit(&known_int, lhs) || !has_bit(&known_int, rhs) {
                    return false;
                }
                dst
            }
            KernelOp::AddIntImm { dst, lhs, .. } => {
                if !has_bit(&known_int, lhs) {
                    return false;
                }
                dst
            }
            KernelOp::MoveInt { dst, src } => {
                if !has_bit(&known_int, src) {
                    return false;
                }
                dst
            }
        };
        if is_ctrl(dst) {
            return false;
        }
        set_bit(&mut known_int, dst);
    }
    true
}

/// Accumulates `count` steps of `sum += index; index += step` in wrapping
/// 64-bit integer arithmetic (starting at the current `index` already prepared
/// by `OP_FORLOOP`).
fn sum_batch(mut sum: i64, mut index: i64, step: i64, count: u64) -> i64 {
    for _ in 0..count {
        sum = sum.wrapping_add(index);
        index = index.wrapping_add(step);
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile::Proto;
    use crate::compile::opcodes::{OFFSET_SJ, create_abck, create_abx, create_sj};
    use alloc::rc::Rc;

    fn make_proto_data(code: Vec<u32>) -> ProtoData {
        let mut proto = Proto::new(None);
        proto.code = code;
        ProtoData::new(proto, Box::new([]), Box::new([]), Box::new([]))
    }

    fn sum_loop_code() -> (Vec<u32>, u32) {
        let backedge = create_abx(OpCode::ForLoop, 1, 3);
        let code = alloc::vec![
            create_abck(OpCode::Add, 0, 0, 3, 0),
            create_abck(OpCode::MmBin, 0, 3, 6, 0),
            backedge,
        ];
        (code, backedge)
    }

    /// Appends [`sum_loop_code`]'s loop after `code`. A loop that a
    /// recognizer accepts keeps [`statically_all_negative`] `false`, so the
    /// other loops of `code` take the counting path to `HOT_THRESHOLD`.
    fn with_compiled_loop(mut code: Vec<u32>) -> Vec<u32> {
        code.extend(sum_loop_code().0);
        code
    }

    fn call_backedge(
        data: &ProtoData,
        kind: BackedgeKind,
        loop_start: usize,
        instr: u32,
        regs: &mut [Value; 256],
        heap: &mut Heap,
        interrupt: &AtomicBool,
    ) -> (ExecOutcome, bool) {
        let packed = on_backedge(
            data,
            pack_kind_instr(kind, instr),
            loop_start,
            regs,
            heap,
            interrupt,
        );
        (unpack_outcome(packed), unpack_silence(packed))
    }

    #[test]
    fn hotness_threshold_delays_recognition_and_caches_positive_kernel() {
        let (code, backedge) = sum_loop_code();
        let data = make_proto_data(code);
        let mut heap = Heap::default();
        let interrupt = AtomicBool::new(false);
        let mut regs = [Value::Nil; 256];
        // After iteration 1 (i = 1 -> sum = 1) and OP_FORLOOP advance to i = 2
        // with 499 remaining backedges (so total loop is 1..=501; kernel runs
        // 499 iterations i = 2..=500, leaving count = 0 and i = 501 for the
        // body at loop_start = 0).
        regs[..4].copy_from_slice(&[
            Value::Integer(1),
            Value::Integer(499),
            Value::Integer(1),
            Value::Integer(2),
        ]);

        // First HOT_THRESHOLD - 1 backedges only count inline with zero heap allocation.
        for _ in 0..HOT_THRESHOLD - 1 {
            let (outcome, silence) = call_backedge(
                &data,
                BackedgeKind::ForInt,
                0,
                backedge,
                &mut regs,
                &mut heap,
                &interrupt,
            );
            assert_eq!(outcome, ExecOutcome::Continue);
            assert!(!silence);
            assert_eq!(data.hotloops.heap_bytes(), 0);
            assert!(matches!(regs[0], Value::Integer(1)));
            assert!(matches!(regs[1], Value::Integer(499)));
        }

        // At HOT_THRESHOLD, recognition runs, allocates the cache, and commits a batch.
        let (outcome, silence) = call_backedge(
            &data,
            BackedgeKind::ForInt,
            0,
            backedge,
            &mut regs,
            &mut heap,
            &interrupt,
        );
        assert_eq!(outcome, ExecOutcome::Continue);
        assert!(!silence);
        assert!(data.hotloops.heap_bytes() > 0);
        assert!(!data.hotloops.should_skip(0, BackedgeKind::ForInt));
        // 499 iterations (i = 2..=500) committed: sum(1..=500) = 125250, next i = 501.
        assert!(matches!(regs[0], Value::Integer(125_250)));
        assert!(matches!(regs[1], Value::Integer(0)));
        assert!(matches!(regs[3], Value::Integer(501)));
    }

    #[test]
    fn negative_recognition_caches_and_sets_fast_skip() {
        // Unsupported body: LEN is outside the arithmetic/array recognizers.
        let backedge = create_abx(OpCode::ForLoop, 1, 2);
        let code = with_compiled_loop(alloc::vec![create_abck(OpCode::Len, 0, 3, 0, 0), backedge]);
        let data = make_proto_data(code);
        let mut heap = Heap::default();
        let interrupt = AtomicBool::new(false);
        let mut regs = [Value::Nil; 256];
        regs[..4].copy_from_slice(&[
            Value::Integer(0),
            Value::Integer(200),
            Value::Integer(1),
            Value::Integer(2),
        ]);

        for _ in 0..HOT_THRESHOLD - 1 {
            assert!(!data.hotloops.should_skip(0, BackedgeKind::ForInt));
            call_backedge(
                &data,
                BackedgeKind::ForInt,
                0,
                backedge,
                &mut regs,
                &mut heap,
                &interrupt,
            );
        }
        call_backedge(
            &data,
            BackedgeKind::ForInt,
            0,
            backedge,
            &mut regs,
            &mut heap,
            &interrupt,
        );
        // Fast skip set for ForInt at loop_start = 0, but NOT for other kinds.
        assert!(data.hotloops.should_skip(0, BackedgeKind::ForInt));
        assert!(!data.hotloops.should_skip(0, BackedgeKind::ForFloat));
        assert!(!data.hotloops.should_skip(0, BackedgeKind::TFor));
        assert!(!data.hotloops.should_skip(0, BackedgeKind::Jump));
    }

    #[test]
    fn for_float_and_for_int_cache_independently_at_same_pc() {
        let (code, backedge) = sum_loop_code();
        let data = make_proto_data(code);
        let mut heap = Heap::default();
        let interrupt = AtomicBool::new(false);
        let mut regs = [Value::Nil; 256];
        regs[..4].copy_from_slice(&[
            Value::Float(1.0),
            Value::Float(100.0),
            Value::Float(1.0),
            Value::Float(2.0),
        ]);

        // Run ForFloat until recognized and executed (commits i = 2..=99, leaving 100.0).
        for _ in 0..HOT_THRESHOLD {
            call_backedge(
                &data,
                BackedgeKind::ForFloat,
                0,
                backedge,
                &mut regs,
                &mut heap,
                &interrupt,
            );
        }
        assert!(!data.hotloops.should_skip(0, BackedgeKind::ForFloat));
        assert!(!data.hotloops.should_skip(0, BackedgeKind::ForInt));
        assert!(matches!(regs[0], Value::Float(v) if v == 4950.0));
        assert!(matches!(regs[3], Value::Float(v) if v == 100.0));

        // Now run ForInt at the same loop: must independently recognize and accelerate.
        regs[..4].copy_from_slice(&[
            Value::Integer(1),
            Value::Integer(199),
            Value::Integer(1),
            Value::Integer(2),
        ]);
        for _ in 0..HOT_THRESHOLD {
            call_backedge(
                &data,
                BackedgeKind::ForInt,
                0,
                backedge,
                &mut regs,
                &mut heap,
                &interrupt,
            );
        }
        assert!(matches!(regs[0], Value::Integer(20_100)));
        assert!(matches!(regs[1], Value::Integer(0)));
        assert!(matches!(regs[3], Value::Integer(201)));
    }

    #[test]
    fn repeated_entry_guard_rejects_demote_compiled_loop() {
        use crate::compile::opcodes::TagMethod;
        use crate::table::Table;
        use crate::value::RustFunction;

        // `for _, v in gen do s = s + v end` with base = 6, acc = 2: statically a
        // generic `for` kernel, but driven by a non-builtin iterator at runtime.
        let tfor = create_abx(OpCode::TForLoop, 6, 4);
        let code = alloc::vec![
            create_abck(OpCode::Add, 2, 2, 10, 0),
            create_abck(OpCode::MmBin, 2, 10, TagMethod::Add as u32, 0),
            create_abck(OpCode::TForCall, 6, 0, 2, 0),
            tfor,
        ];
        let data = make_proto_data(code);
        let mut heap = Heap::default();
        let next_h = heap.alloc(RustFunction::default());
        let aux_h = heap.alloc(RustFunction::default());
        let custom_h = heap.alloc(RustFunction::default());
        heap.set_base_iterators(Some(next_h), Some(aux_h));
        let tbl = heap.alloc(Table::with_capacity(4, 0));
        let interrupt = AtomicBool::new(false);
        let mut regs = [Value::Nil; 256];
        regs[2] = Value::Integer(0);
        regs[6] = Value::RustFunction(custom_h);
        regs[7] = Value::Table(tbl);
        regs[9] = Value::Integer(1);
        regs[10] = Value::Integer(10);

        // Counting, then recognition plus the first reject at HOT_THRESHOLD.
        for _ in 0..HOT_THRESHOLD {
            let (outcome, _) = call_backedge(
                &data,
                BackedgeKind::TFor,
                0,
                tfor,
                &mut regs,
                &mut heap,
                &interrupt,
            );
            assert_eq!(outcome, ExecOutcome::Continue);
        }
        let compiled_bytes = data.hotloops.heap_bytes();
        let compiled_total = heap.total_bytes();
        assert!(compiled_bytes > 0);

        // The kernel stays compiled until REJECT_LIMIT consecutive rejects.
        for _ in 1..REJECT_LIMIT - 1 {
            call_backedge(
                &data,
                BackedgeKind::TFor,
                0,
                tfor,
                &mut regs,
                &mut heap,
                &interrupt,
            );
        }
        assert!(!data.hotloops.should_skip(0, BackedgeKind::TFor));
        assert_eq!(data.hotloops.heap_bytes(), compiled_bytes);

        // The last reject demotes it: negative cache, kernel bytes released.
        let (outcome, _) = call_backedge(
            &data,
            BackedgeKind::TFor,
            0,
            tfor,
            &mut regs,
            &mut heap,
            &interrupt,
        );
        assert_eq!(outcome, ExecOutcome::Continue);
        assert!(data.hotloops.should_skip(0, BackedgeKind::TFor));
        let freed = compiled_bytes - data.hotloops.heap_bytes();
        assert!(freed > 0);
        assert_eq!(heap.total_bytes(), compiled_total - freed);
        // Rejects never touch registers.
        assert!(matches!(regs[2], Value::Integer(0)));
        assert!(matches!(regs[9], Value::Integer(1)));
        assert!(matches!(regs[10], Value::Integer(10)));
    }

    #[test]
    fn stub_recognizers_return_none_and_cache_negative() {
        let tfor = create_abx(OpCode::TForLoop, 0, 2);
        let jmp = create_sj(OpCode::Jmp, (OFFSET_SJ - 2) as u32, 0);
        let code = with_compiled_loop(alloc::vec![
            create_abck(OpCode::Move, 0, 0, 0, 0),
            tfor,
            create_abck(OpCode::Move, 0, 0, 0, 0),
            jmp,
        ]);
        let data = make_proto_data(code);
        let mut heap = Heap::default();
        let interrupt = AtomicBool::new(false);
        let mut regs = [Value::Nil; 256];

        for _ in 0..HOT_THRESHOLD {
            call_backedge(
                &data,
                BackedgeKind::TFor,
                0,
                tfor,
                &mut regs,
                &mut heap,
                &interrupt,
            );
        }
        assert!(data.hotloops.should_skip(0, BackedgeKind::TFor));
        assert!(!data.hotloops.should_skip(2, BackedgeKind::Jump));

        for _ in 0..HOT_THRESHOLD {
            call_backedge(
                &data,
                BackedgeKind::Jump,
                2,
                jmp,
                &mut regs,
                &mut heap,
                &interrupt,
            );
        }
        assert!(data.hotloops.should_skip(2, BackedgeKind::Jump));
    }

    #[test]
    fn side_exit_respects_interrupt_flag_and_leaves_registers_untouched() {
        let kernel = LoopKernel::ForInt(ForIntKernel {
            base: 1,
            ops: Box::from([KernelOp::AddInt {
                dst: 0,
                lhs: 0,
                rhs: 3,
            }]),
        });
        let mut heap = Heap::default();
        let interrupt = AtomicBool::new(true);
        let mut regs = [Value::Nil; 256];
        regs[..4].copy_from_slice(&[
            Value::Integer(1),
            Value::Integer(10_000),
            Value::Integer(1),
            Value::Integer(2),
        ]);
        let before_bytes = heap.total_bytes();
        let mut ctx = ExecCtx {
            regs: &mut regs,
            constants: &[],
            heap: &mut heap,
            interrupt: &interrupt,
        };
        let out = execute_kernel(&kernel, &mut ctx);
        assert_eq!(out, ExecOutcome::Continue);
        assert_eq!(heap.total_bytes(), before_bytes);
        assert!(matches!(regs[0], Value::Integer(1)));
        assert!(matches!(regs[1], Value::Integer(10_000)));
        assert!(matches!(regs[3], Value::Integer(2)));
    }

    #[test]
    fn side_exit_commits_bounded_batch_without_allocating() {
        let kernel = LoopKernel::ForInt(ForIntKernel {
            base: 1,
            ops: Box::from([KernelOp::AddInt {
                dst: 0,
                lhs: 0,
                rhs: 3,
            }]),
        });
        let mut heap = Heap::default();
        let interrupt = AtomicBool::new(false);
        let mut regs = [Value::Nil; 256];
        regs[..4].copy_from_slice(&[
            Value::Integer(1),
            Value::Integer(10_000),
            Value::Integer(1),
            Value::Integer(2),
        ]);
        let before_bytes = heap.total_bytes();
        let mut ctx = ExecCtx {
            regs: &mut regs,
            constants: &[],
            heap: &mut heap,
            interrupt: &interrupt,
        };
        let out = execute_kernel(&kernel, &mut ctx);
        assert_eq!(out, ExecOutcome::Continue);
        // Zero Lua heap allocations during execution.
        assert_eq!(heap.total_bytes(), before_bytes);
        // At most BATCH_LIMIT iterations (i = 2..=1 + BATCH_LIMIT) committed.
        let last_added = 1 + BATCH_LIMIT as i64;
        let expected_sum = last_added * (last_added + 1) / 2;
        assert!(matches!(regs[0], Value::Integer(v) if v == expected_sum));
        assert!(matches!(regs[1], Value::Integer(v) if v == 10_000 - BATCH_LIMIT as i64));
        assert!(matches!(regs[3], Value::Integer(v) if v == last_added + 1));
    }

    #[test]
    fn multi_op_kernel_commits_whole_iterations_or_side_exits_cleanly() {
        // r0 = r0 + r3 (index); r4 = r4 + r5 (r5 is checked before mutating r0!)
        let kernel = LoopKernel::ForInt(ForIntKernel {
            base: 1,
            ops: Box::from([
                KernelOp::AddInt {
                    dst: 0,
                    lhs: 0,
                    rhs: 3,
                },
                KernelOp::AddInt {
                    dst: 4,
                    lhs: 4,
                    rhs: 5,
                },
            ]),
        });
        let mut heap = Heap::default();
        let interrupt = AtomicBool::new(false);
        let mut regs = [Value::Nil; 256];
        // r5 is Nil -> second op would fail -> side-exit MUST NOT mutate r0!
        regs[..6].copy_from_slice(&[
            Value::Integer(10),
            Value::Integer(99),
            Value::Integer(1),
            Value::Integer(2),
            Value::Integer(20),
            Value::Nil,
        ]);
        let mut ctx = ExecCtx {
            regs: &mut regs,
            constants: &[],
            heap: &mut heap,
            interrupt: &interrupt,
        };
        assert_eq!(execute_kernel(&kernel, &mut ctx), ExecOutcome::Continue);
        assert!(matches!(regs[0], Value::Integer(10)));
        assert!(matches!(regs[1], Value::Integer(99)));
        assert!(matches!(regs[3], Value::Integer(2)));
        assert!(matches!(regs[4], Value::Integer(20)));

        // Now give r5 an integer: all 99 iterations (i = 2..=100) commit atomically.
        regs[5] = Value::Integer(3);
        let mut ctx = ExecCtx {
            regs: &mut regs,
            constants: &[],
            heap: &mut heap,
            interrupt: &interrupt,
        };
        assert_eq!(execute_kernel(&kernel, &mut ctx), ExecOutcome::Continue);
        // sum(2..=100) = 5049 -> r0 = 10 + 5049 = 5059; r4 = 20 + 99*3 = 317; next i = 101.
        assert!(matches!(regs[0], Value::Integer(5059)));
        assert!(matches!(regs[1], Value::Integer(0)));
        assert!(matches!(regs[3], Value::Integer(101)));
        assert!(matches!(regs[4], Value::Integer(317)));
    }

    #[test]
    fn separate_prototypes_have_isolated_caches() {
        let (code_a, backedge) = sum_loop_code();
        let data_a = Rc::new(make_proto_data(code_a));
        let backedge_b = create_abx(OpCode::ForLoop, 1, 2);
        let data_b = Rc::new(make_proto_data(alloc::vec![
            create_abck(OpCode::Len, 0, 3, 0, 0),
            backedge_b,
        ]));
        let mut heap = Heap::default();
        let interrupt = AtomicBool::new(false);
        let mut regs = [Value::Nil; 256];
        regs[..4].copy_from_slice(&[
            Value::Integer(1),
            Value::Integer(199),
            Value::Integer(1),
            Value::Integer(2),
        ]);
        for _ in 0..HOT_THRESHOLD {
            call_backedge(
                &data_a,
                BackedgeKind::ForInt,
                0,
                backedge,
                &mut regs,
                &mut heap,
                &interrupt,
            );
        }
        // Reloaded / different prototype starts fresh and never inherits data_a's kernel.
        assert_eq!(data_b.hotloops.heap_bytes(), 0);
        assert!(!data_b.hotloops.should_skip(0, BackedgeKind::ForInt));
        regs[..4].copy_from_slice(&[
            Value::Integer(1),
            Value::Integer(199),
            Value::Integer(1),
            Value::Integer(2),
        ]);
        for _ in 0..HOT_THRESHOLD {
            call_backedge(
                &data_b,
                BackedgeKind::ForInt,
                0,
                backedge_b,
                &mut regs,
                &mut heap,
                &interrupt,
            );
        }
        assert!(data_b.hotloops.should_skip(0, BackedgeKind::ForInt));
        assert!(matches!(regs[0], Value::Integer(1)));
    }

    #[test]
    fn first_negative_loop_makes_statically_negative_prototype_all_negative() {
        // #142: two `while` loops whose bodies no recognizer accepts (a CALL).
        // When the first turns negative at HOT_THRESHOLD, the second has
        // never run, but it can never compile either: the prototype becomes
        // all_negative and silences the trap for both.
        let jmp = create_sj(OpCode::Jmp, (OFFSET_SJ - 2) as u32, 0);
        let loops = alloc::vec![
            create_abck(OpCode::Call, 0, 1, 1, 0),
            jmp,
            create_abck(OpCode::Call, 0, 1, 1, 0),
            jmp,
        ];
        let data = make_proto_data(loops.clone());
        let mut heap = Heap::default();
        let interrupt = AtomicBool::new(false);
        let mut regs = [Value::Nil; 256];
        for _ in 0..HOT_THRESHOLD - 1 {
            let (_, silence) = call_backedge(
                &data,
                BackedgeKind::Jump,
                0,
                jmp,
                &mut regs,
                &mut heap,
                &interrupt,
            );
            assert!(!silence);
        }
        let (_, silence) = call_backedge(
            &data,
            BackedgeKind::Jump,
            0,
            jmp,
            &mut regs,
            &mut heap,
            &interrupt,
        );
        assert!(silence);
        assert!(!data.hotloops.trap_flag(&interrupt).load(Ordering::Relaxed));
        // The second loop is skipped without an entry of its own, and its
        // first backedge keeps the trap silenced.
        assert!(data.hotloops.should_skip(2, BackedgeKind::Jump));
        assert!(!data.hotloops.should_skip(2, BackedgeKind::TFor));
        let (_, silence) = call_backedge(
            &data,
            BackedgeKind::Jump,
            2,
            jmp,
            &mut regs,
            &mut heap,
            &interrupt,
        );
        assert!(silence);

        // A loop that compiles after them keeps the prototype watched.
        let data = make_proto_data(with_compiled_loop(loops));
        for _ in 0..HOT_THRESHOLD {
            let (_, silence) = call_backedge(
                &data,
                BackedgeKind::Jump,
                0,
                jmp,
                &mut regs,
                &mut heap,
                &interrupt,
            );
            assert!(!silence);
        }
        assert!(data.hotloops.trap_flag(&interrupt).load(Ordering::Relaxed));
        assert!(!data.hotloops.should_skip(2, BackedgeKind::Jump));
    }

    #[test]
    fn classify_backedges_marks_prototypes_without_trap_polled_backedges() {
        // #142: a prototype without OP_FORLOOP or backward OP_JMP (here a
        // forward JMP and a generic `for`, which polls `interrupt` itself)
        // does not re-arm the trap; one with either does; an unclassified
        // prototype re-arms.
        let tfor = create_abx(OpCode::TForLoop, 0, 2);
        let fwd = create_sj(OpCode::Jmp, (OFFSET_SJ + 1) as u32, 0);
        let loopless = make_proto_data(alloc::vec![
            fwd,
            create_abck(OpCode::Move, 0, 0, 0, 0),
            create_abck(OpCode::Move, 0, 0, 0, 0),
            tfor,
        ]);
        assert!(loopless.hotloops.rearms_trap());
        loopless.hotloops.classify_backedges(&loopless.proto.code);
        assert!(!loopless.hotloops.rearms_trap());

        let back = create_sj(OpCode::Jmp, (OFFSET_SJ - 2) as u32, 0);
        let while_loop = make_proto_data(alloc::vec![create_abck(OpCode::Move, 0, 0, 0, 0), back]);
        while_loop
            .hotloops
            .classify_backedges(&while_loop.proto.code);
        assert!(while_loop.hotloops.rearms_trap());

        let for_loop = make_proto_data(sum_loop_code().0);
        for_loop.hotloops.classify_backedges(&for_loop.proto.code);
        assert!(for_loop.hotloops.rearms_trap());
    }

    #[test]
    fn sealed_inner_loop_and_all_negative_trap_flag() {
        let jmp = create_sj(OpCode::Jmp, (OFFSET_SJ - 2) as u32, 0);
        let code = alloc::vec![create_abck(OpCode::Move, 0, 0, 0, 0), jmp];
        let data = make_proto_data(code);
        let mut heap = Heap::default();
        let interrupt = AtomicBool::new(false);
        let mut regs = [Value::Nil; 256];

        // Before HOT_THRESHOLD, trap_flag points to HOTLOOP_WATCH (true).
        assert!(data.hotloops.trap_flag(&interrupt).load(Ordering::Relaxed));
        for _ in 0..HOT_THRESHOLD - 1 {
            let (_, silence) = call_backedge(
                &data,
                BackedgeKind::Jump,
                0,
                jmp,
                &mut regs,
                &mut heap,
                &interrupt,
            );
            assert!(!silence);
        }
        // At HOT_THRESHOLD, the sole backedge becomes Negative -> all_negative = true,
        // so trap_flag points directly to `interrupt` (false).
        let (_, silence) = call_backedge(
            &data,
            BackedgeKind::Jump,
            0,
            jmp,
            &mut regs,
            &mut heap,
            &interrupt,
        );
        assert!(silence);
        assert!(!data.hotloops.trap_flag(&interrupt).load(Ordering::Relaxed));

        // A FORLOOP body containing a JMP (e.g., break) is NOT sealed, whereas
        // a straight-line arithmetic body IS sealed.
        let fl_sealed = create_abx(OpCode::ForLoop, 1, 3);
        let sealed_code = [
            create_abck(OpCode::Sub, 0, 0, 3, 0),
            create_abck(OpCode::MmBin, 0, 3, 7, 0),
            fl_sealed,
        ];
        assert!(is_sealed_inner_loop(
            BackedgeKind::ForInt,
            &sealed_code,
            0,
            3
        ));
        assert!(is_sealed_inner_loop(
            BackedgeKind::ForFloat,
            &sealed_code,
            0,
            3
        ));
        assert!(!is_sealed_inner_loop(
            BackedgeKind::TFor,
            &sealed_code,
            0,
            3
        ));

        let fl_unsealed = create_abx(OpCode::ForLoop, 1, 4);
        let unsealed_code = [
            create_abck(OpCode::Sub, 0, 0, 3, 0),
            create_abck(OpCode::MmBin, 0, 3, 7, 0),
            create_sj(OpCode::Jmp, (OFFSET_SJ + 1) as u32, 0),
            fl_unsealed,
        ];
        assert!(!is_sealed_inner_loop(
            BackedgeKind::ForInt,
            &unsealed_code,
            0,
            4
        ));

        // #129: a forward JMP that lands inside the body or on the FORLOOP
        // itself (`if` exits, `goto continue`) keeps the loop sealed; a
        // backward JMP (inner `while`) does not.
        let fl = create_abx(OpCode::ForLoop, 1, 5);
        let if_code = [
            create_abck(OpCode::Test, 0, 0, 0, 0),
            create_sj(OpCode::Jmp, (OFFSET_SJ + 1) as u32, 0),
            create_abck(OpCode::Move, 0, 1, 0, 0),
            create_sj(OpCode::Jmp, OFFSET_SJ as u32, 0),
            create_abck(OpCode::Move, 1, 0, 0, 0),
            fl,
        ];
        assert!(is_sealed_inner_loop(BackedgeKind::ForInt, &if_code, 0, 6));
        let mut back_code = if_code;
        back_code[3] = create_sj(OpCode::Jmp, (OFFSET_SJ - 3) as u32, 0);
        assert!(!is_sealed_inner_loop(
            BackedgeKind::ForInt,
            &back_code,
            0,
            6
        ));
        // A sealed negative hit keeps the trap disarmed for re-entries until
        // the loop's exit branch re-arms it (#129).
        let data = make_proto_data(if_code.to_vec());
        data.hotloops
            .record_negative_skip(BackedgeKind::ForInt, 0, true, true);
        assert!(!data.hotloops.trap_flag(&interrupt).load(Ordering::Relaxed));
        assert!(
            data.hotloops
                .exit_trap_flag(&interrupt)
                .load(Ordering::Relaxed)
        );
        assert!(data.hotloops.trap_flag(&interrupt).load(Ordering::Relaxed));
        assert_eq!(
            data.hotloops.check_negative_skip(0, BackedgeKind::ForInt),
            2
        );
        assert!(!data.hotloops.trap_flag(&interrupt).load(Ordering::Relaxed));
        let mut break_code = if_code;
        break_code[3] = create_sj(OpCode::Jmp, (OFFSET_SJ + 2) as u32, 0);
        assert!(!is_sealed_inner_loop(
            BackedgeKind::ForInt,
            &break_code,
            0,
            6
        ));
    }

    #[test]
    fn tight_memory_limit_skips_cache_growth_without_accounting_drift() {
        let (code, backedge) = sum_loop_code();
        let data = make_proto_data(code);
        // Set memory limit to 0 so has_headroom fails for any cache allocation.
        let mut heap = Heap::default();
        heap.set_memory_limit(Some(0));
        let before = heap.total_bytes();
        let interrupt = AtomicBool::new(false);
        let mut regs = [Value::Nil; 256];
        regs[..4].copy_from_slice(&[
            Value::Integer(1),
            Value::Integer(200),
            Value::Integer(1),
            Value::Integer(2),
        ]);
        for _ in 0..HOT_THRESHOLD + 5 {
            let (outcome, silence) = call_backedge(
                &data,
                BackedgeKind::ForInt,
                0,
                backedge,
                &mut regs,
                &mut heap,
                &interrupt,
            );
            assert_eq!(outcome, ExecOutcome::Continue);
            assert!(!silence);
        }
        assert_eq!(data.hotloops.heap_bytes(), 0);
        assert_eq!(heap.total_bytes(), before);
    }

    #[test]
    fn malformed_backedge_offsets_are_safely_ignored() {
        let code = alloc::vec![create_abx(OpCode::ForLoop, 1, 99)];
        let data = make_proto_data(code);
        let mut heap = Heap::default();
        let interrupt = AtomicBool::new(false);
        let mut regs = [Value::Nil; 256];
        let (outcome, silence) = call_backedge(
            &data,
            BackedgeKind::ForInt,
            0,
            create_abx(OpCode::ForLoop, 1, 99),
            &mut regs,
            &mut heap,
            &interrupt,
        );
        assert_eq!(outcome, ExecOutcome::Continue);
        assert!(!silence);
        assert_eq!(data.hotloops.heap_bytes(), 0);
    }
}
