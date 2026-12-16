//! The collector (manual §2.5), a port of `lgc.c` organised by the
//! reference's phases.
//!
//! # Layout
//!
//! - `mod.rs` (this file): the driver. The phases ([`GcState`], as
//!   `lgc.h`), the collector's own data in the heap ([`GcData`]: the
//!   persistent gray worklist and the lists the hooks share), marking and
//!   blackening, [`Heap::full_gc`] (`luaC_fullgc`), [`Heap::atomic`]
//!   (`atomic`) and the sweep.
//! - `weak.rs`: weak tables and ephemerons ([`TableMode`], the
//!   `convergeephemerons` / `clearbykeys` / `clearbyvalues` hooks). #41
//!   fills it.
//! - `finalize.rs`: objects with `__gc` (`separatetobefnz`,
//!   `markbeingfnz`, `luaC_checkfinalizer`, `udata2finalize`).
//! - `incremental.rs`: stepping (`singlestep`, `incstep`, `luaC_step`),
//!   debt pacing (`setpause`) and the write barriers (`luaC_barrier`,
//!   `luaC_barrierback`).
//! - `generational.rs`: generational mode (`youngcollection`,
//!   `atomic2gen`, `entergen`, `minor2inc`, `checkminormajor`,
//!   `checkmajorminor`) and how the reference's age-ordered lists map onto
//!   the arenas.
//!
//! # A cycle
//!
//! A cycle runs through the reference's states in order, either in one go
//! inside [`Heap::full_gc`] or in bounded steps at the VM's safe points
//! (`gc/incremental.rs`), so it can be interrupted between any two states
//! and inside propagation and sweeping:
//!
//! 1. [`GcState::Pause`] → [`GcState::Propagate`]: `restartcollection`.
//!    The gray worklist is cleared and the roots ([`Roots`], the heap's own
//!    names, and the objects waiting for their finalizer) are marked.
//! 2. [`GcState::Propagate`]: `propagatemark` until the worklist is empty.
//!    A new entry that is still white is coloured gray; entries that are
//!    already gray or black are dropped, so every object is traced at most
//!    once. The worklist is a `Vec`, so a chain of a million tables needs
//!    no recursion.
//! 3. [`GcState::EnterAtomic`] / [`GcState::Atomic`]: [`Heap::atomic`]
//!    re-marks the roots, propagates (including the gray-again list the
//!    backward barrier fills), and runs the weak-table and finalizer hooks
//!    in the reference order. Dead short strings then leave the intern
//!    table, and the current white flips: what the cycle did not reach is
//!    now dead.
//! 4. [`GcState::SwpAllGc`], [`GcState::SwpFinObj`],
//!    [`GcState::SwpToBeFnz`], [`GcState::SwpEnd`]: every arena frees its
//!    dead objects (their handles become stale) in bounded steps and turns
//!    the survivors white again, lowering the byte estimate as it frees.
//!    `setpause` then waits until the heap reaches `pause`% of the bytes
//!    the cycle marked.
//! 5. [`GcState::CallFin`] → [`GcState::Pause`]: the VM runs pending
//!    finalizers at its safe points (`GCTM`, `vm/gc.rs`).
//!
//! A root or reference with a stale handle is ignored. The collector never
//! panics because of one.

mod finalize;
mod generational;
mod incremental;
#[cfg(test)]
mod tests;
mod weak;

pub(crate) use generational::GcKind;
pub(crate) use weak::TableMode;

use alloc::vec::Vec;
use core::mem::size_of;

use super::arena::{Age, Color};
use super::{Gc, GcRef, Heap, HeapObject, Tracer, object_bytes};
use crate::heap::Trace;
use crate::table::Table;
use crate::value::{LuaProto, LuaString, Thread, Value};

/// The number of parameters of `collectgarbage("param", …)` (`LUA_GCPN`).
pub(crate) const GC_PARAM_COUNT: usize = 6;

/// The index of each parameter (`LUA_GCP*`), in the order of `lgc.h`.
pub(crate) mod param {
    /// `minormul` (`LUA_GCPMINORMUL`): a minor collection runs after the
    /// heap grew by this percentage of the bytes in use after the last
    /// major collection.
    pub(crate) const MINORMUL: usize = 0;
    /// `majorminor` (`LUA_GCPMAJORMINOR`): a major collection that frees
    /// more than this percentage of the bytes added since the last one
    /// returns to minor collections.
    pub(crate) const MAJORMINOR: usize = 1;
    /// `minormajor` (`LUA_GCPMINORMAJOR`): minor collections shift to
    /// major ones once the bytes that became old reach this percentage of
    /// the bytes in use after the last major collection.
    pub(crate) const MINORMAJOR: usize = 2;
    /// `pause` (`LUA_GCPPAUSE`): the heap must grow to this percentage of
    /// the bytes marked in the last cycle before the next one starts.
    pub(crate) const PAUSE: usize = 3;
    /// `stepmul` (`LUA_GCPSTEPMUL`): work units per allocated word.
    #[allow(dead_code)] // For #44 / the incremental steps.
    pub(crate) const STEPMUL: usize = 4;
    /// `stepsize` (`LUA_GCPSTEPSIZE`): bytes to allocate before the next
    /// step.
    #[allow(dead_code)] // For #44 / the incremental steps.
    pub(crate) const STEPSIZE: usize = 5;
}

/// The default parameters (`LUAI_*` of `lgc.h`), encoded as
/// `luaO_codeparam` stores them. `stepsize` is `200 * sizeof(Table)` in the
/// reference, so it follows the size of this crate's `Table`.
pub(crate) fn default_params() -> [u8; GC_PARAM_COUNT] {
    [
        codeparam(20),                              // LUAI_GENMINORMUL
        codeparam(50),                              // LUAI_MAJORMINOR
        codeparam(70),                              // LUAI_MINORMAJOR
        codeparam(250),                             // LUAI_GCPAUSE
        codeparam(200),                             // LUAI_GCMUL
        codeparam(200 * size_of::<Table>() as u32), // LUAI_GCSTEPSIZE
    ]
}

/// Encodes `p` as a floating-point byte, `(eeeexxxx)` (`luaO_codeparam`):
/// the value is `(1xxxx) * 2^(eeee - 8)` when `eeee != 0`, and
/// `(xxxx) * 2^-7` otherwise.
fn codeparam(p: u32) -> u8 {
    // `(0x1F << 7) * 100`: past this the exponent would overflow.
    if u64::from(p) >= (0x1F_u64 << 7) * 100 {
        return 0xFF;
    }
    let p = (p * 128).div_ceil(100);
    if p < 0x10 {
        return p as u8;
    }
    let log = ceillog2(p + 1) - 5;
    (((p >> log) - 0x10) | ((log + 1) << 4)) as u8
}

/// The smallest `e` with `2^e >= x` (`luaO_ceillog2`).
fn ceillog2(x: u32) -> u32 {
    debug_assert!(x > 0);
    32 - (x - 1).leading_zeros()
}

/// Computes `p * x`, where `p` is a floating-point byte (`luaO_applyparam`).
fn applyparam(p: u8, x: i64) -> i64 {
    const MAX_LMEM: i64 = i64::MAX;
    let mut m = i64::from(p & 0xF);
    let mut e = i64::from(p >> 4);
    if e > 0 {
        e -= 1;
        m += 0x10;
    }
    e -= 7;
    if e >= 0 {
        if x < (MAX_LMEM / 0x1F) >> e {
            (x * m) << e
        } else {
            MAX_LMEM
        }
    } else {
        let e = -e;
        if x < MAX_LMEM / 0x1F {
            (x * m) >> e
        } else if (x >> e) < MAX_LMEM / 0x1F {
            (x >> e) * m
        } else {
            MAX_LMEM
        }
    }
}

/// The phase of a collection cycle (`GCS*` of `lgc.h`), in cycle order.
///
/// [`Heap::full_gc`] passes through every state in one call and rests in
/// [`Pause`](Self::Pause) between cycles; the incremental collector stops
/// between steps anywhere from `Propagate` to `CallFin`
/// (`gc/incremental.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum GcState {
    /// Marking: gray objects are traced (`GCSpropagate`).
    Propagate,
    /// The worklist is empty; the atomic phase is next (`GCSenteratomic`).
    EnterAtomic,
    /// The atomic phase runs (`GCSatomic`).
    Atomic,
    /// Sweeping the ordinary objects (`GCSswpallgc`).
    SwpAllGc,
    /// Sweeping the objects with finalizers (`GCSswpfinobj`).
    SwpFinObj,
    /// Sweeping the objects waiting for their finalizer (`GCSswptobefnz`).
    SwpToBeFnz,
    /// The sweep is done (`GCSswpend`).
    SwpEnd,
    /// Finalizers are pending (`GCScallfin`).
    CallFin,
    /// Between cycles (`GCSpause`).
    #[default]
    Pause,
}

/// The collector's state inside the [`Heap`] (the GC fields of
/// `global_State`).
#[derive(Debug, Default)]
pub(crate) struct GcData {
    /// The current phase.
    pub(crate) state: GcState,
    /// The collector mode (`gckind`).
    pub(crate) kind: GcKind,
    /// The white new objects are allocated with (`currentwhite`). The other
    /// white (`otherwhite`) is the colour of the objects the running cycle
    /// did not reach, so they are dead.
    pub(crate) current_white: Color,
    /// The gray worklist (`gray`). It lives in the heap so an incremental
    /// cycle (#43) can keep it between steps.
    pub(crate) gray: Tracer,
    /// Tables that a backward barrier turned gray again during marking
    /// (`grayagain`). The atomic phase propagates them after the roots.
    pub(crate) gray_again: Tracer,
    /// Bytes the collector must still allocate before the next step
    /// (`GCdebt`). A step is due when it is not positive, as `luaC_condGC`
    /// checks.
    pub(crate) debt: i64,
    /// Bytes marked so far in the running cycle (`GCmarked`). `setpause`
    /// uses it to compute when the next cycle starts. In generational
    /// mode it counts the bytes that became old since the last major
    /// collection.
    pub(crate) marked: usize,
    /// The bytes marked in the last major collection (`GCmajorminor`),
    /// the base of the generational pacing. Not used in incremental mode.
    pub(crate) major_minor: usize,
    /// Bytes of fixed objects (`luaC_fix`), which are never marked or swept
    /// but count toward `GCmarked` at the start of a cycle so `set_pause`
    /// and `check_major_minor` see the true live heap size.
    pub(crate) fixed_bytes: usize,
    /// Whether the last minor collection made objects `Old1`
    /// (`firstold1 != NULL`), so the next one must run `markold`.
    pub(crate) has_old1: bool,
    /// The `collectgarbage("param", …)` values, encoded as
    /// [`codeparam`] stores them (`gcparams`).
    pub(crate) params: [u8; GC_PARAM_COUNT],
    /// Weak-value tables found during propagation (`weak`), for
    /// `clear_by_values` (#41).
    pub(crate) weak: Vec<Gc<Table>>,
    /// Weak-key tables with white keys found during propagation
    /// (`ephemeron`), for `converge_ephemerons` / `clear_by_keys` (#41).
    pub(crate) ephemeron: Vec<Gc<Table>>,
    /// Tables with weak keys and values (`allweak`), for both clears (#41).
    pub(crate) all_weak: Vec<Gc<Table>>,
    /// Objects marked for finalization (`finobj`), oldest first.
    pub(crate) fin_objects: Vec<GcRef>,
    /// Unreachable objects whose finalizer has not run yet (`tobefnz`).
    /// They are roots until it has. The last entry runs next.
    pub(crate) to_be_finalized: Vec<GcRef>,
    /// The state is closing (`GCSTPCLS`): no object is marked for
    /// finalization any more.
    pub(crate) closing: bool,
    /// The interned name `__mode`, for [`Heap::table_mode`].
    pub(crate) mode_name: Option<Gc<LuaString>>,
    /// The interned name `__gc`, for [`Heap::check_finalizer`].
    pub(crate) gc_name: Option<Gc<LuaString>>,
    /// Where the sweep of each arena continues (`sweepgc`). The cursor is
    /// per arena because the objects live in typed arenas instead of the
    /// reference's `allgc`/`finobj`/`tobefnz` lists.
    pub(crate) sweep: SweepCursor,
    /// Stack limit for shrinking suspended threads during [`GcState::Atomic`]
    /// (`traversethread` → `luaD_shrinkstack`), or `None` in an emergency
    /// collection (`g->gcemergency`). Set from [`Roots::shrink_stack_max`]
    /// for the duration of [`Heap::atomic`].
    pub(crate) shrink_stack_max: Option<usize>,
}

/// The position of an incremental sweep (`sweepgc`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SweepCursor {
    /// The arena being swept, in [`Heap::sweep_arena`] order.
    pub(crate) arena: usize,
    /// The first slot of that arena the next step visits.
    pub(crate) next: usize,
    /// The arena length when its sweep started: objects allocated later are
    /// not swept in this cycle.
    pub(crate) limit: usize,
}

/// The roots of a collection: everything the program can still reach
/// directly.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Roots<'a> {
    /// The registry. In Lua 5.5 it holds the globals table.
    pub(crate) registry: Value,
    /// Threads whose stacks are roots (the running thread and the threads
    /// waiting for it to return).
    pub(crate) threads: &'a [Gc<Thread>],
    /// Further values the caller keeps alive (for example values of the
    /// embedding API that are not on a Lua stack).
    pub(crate) extra: &'a [Value],
    /// The running thread, which lives outside the heap while it runs
    /// (see [`Thread`]).
    pub(crate) running: Option<&'a Thread>,
    /// Stack limit for shrinking suspended threads during the atomic phase
    /// (`traversethread` → `luaD_shrinkstack`), or `None` in an emergency
    /// collection (`g->gcemergency`).
    pub(crate) shrink_stack_max: Option<usize>,
}

impl Heap {
    /// Runs a full collection (`luaC_fullgc`, `fullinc`): frees every
    /// object that is not reachable from `roots`. Returns the number of
    /// freed objects.
    pub(crate) fn full_gc(&mut self, roots: &Roots<'_>) -> usize {
        // A previous step may have left the collector mid-cycle.
        self.finish_cycle(roots);
        self.restart_collection(roots);
        self.propagate_all();
        self.gc.state = GcState::EnterAtomic;
        self.atomic(roots);
        self.gc.state = GcState::SwpAllGc;
        let freed = self.sweep_all();
        self.gc.state = GcState::SwpFinObj;
        self.sweep_fin_objects();
        self.gc.state = GcState::SwpToBeFnz;
        self.sweep_to_be_finalized();
        self.gc.state = GcState::SwpEnd;
        self.clear_table_pool();
        self.interned.shrink_if_sparse(&self.strings);
        self.gc.state = if self.gc.to_be_finalized.is_empty() {
            GcState::Pause
        } else {
            GcState::CallFin
        };
        self.set_pause();
        freed
    }

    /// Ends a full incremental collection after the VM has called the
    /// finalizers it found (`fullinc`: the last `luaC_runtilstate(L,
    /// GCSpause)` calls them in `GCScallfin` and then pauses, then
    /// `setpause`). Without this the collector would stay in `CallFin`, and
    /// the next stepped cycle would only go to `Pause` and report a cycle
    /// that never collected anything (#60).
    pub(crate) fn finish_full_gc(&mut self) {
        if self.gc.state == GcState::CallFin && !self.has_pending_finalizers() {
            self.gc.state = GcState::Pause;
        }
        if self.gc.state == GcState::Pause {
            self.set_pause();
        }
    }

    /// Whether the collector should run a step at the next safe point
    /// (`luaC_condGC`): when the debt is not positive.
    pub(crate) fn should_collect(&self) -> bool {
        self.gc.debt <= 0
    }

    /// Sets the debt (`luaE_setdebt`): the number of bytes the collector
    /// waits for before the next step.
    pub(crate) fn set_debt(&mut self, debt: i64) {
        self.gc.debt = debt;
    }

    /// The current debt (`GCdebt`).
    pub(crate) fn debt(&self) -> i64 {
        self.gc.debt
    }

    /// Waits until the heap reaches `pause`% of the bytes marked in the
    /// cycle that just ended (`setpause`).
    fn set_pause(&mut self) {
        let threshold = applyparam(self.gc.params[param::PAUSE], self.gc.marked as i64);
        let debt = threshold.saturating_sub(self.total_bytes as i64).max(0);
        self.set_debt(debt);
    }

    /// The value of parameter `index` of `collectgarbage("param", …)`, as
    /// the reference reports it (`luaO_applyparam(…, 100)`).
    pub(crate) fn gc_param(&self, index: usize) -> i64 {
        applyparam(self.gc.params[index], 100)
    }

    /// Sets parameter `index` and returns its previous value
    /// (`lua_gc(LUA_GCPARAM)`). `luaB_collectgarbage` passes the value as
    /// a C `int`, so it is truncated to 32 bits first; a value that is then
    /// negative only reads the parameter.
    pub(crate) fn set_gc_param(&mut self, index: usize, value: i64) -> i64 {
        let old = self.gc_param(index);
        let value = value as i32;
        if value >= 0 {
            self.gc.params[index] = codeparam(value as u32);
        }
        old
    }

    /// The current phase of the collector.
    // For `collectgarbage("step")` and the tests.
    pub(crate) fn gc_state(&self) -> GcState {
        self.gc.state
    }

    /// Starts a cycle (`restartcollection`): empties the worklist and the
    /// weak lists and marks the roots (`markroot`).
    fn restart_collection(&mut self, roots: &Roots<'_>) {
        let gc = &mut self.gc;
        gc.gray = Tracer::new();
        gc.gray_again = Tracer::new();
        gc.marked = gc.fixed_bytes;
        gc.weak.clear();
        gc.ephemeron.clear();
        gc.all_weak.clear();
        gc.state = GcState::Propagate;
        self.mark_roots(roots);
        self.mark_being_finalized();
    }

    /// Marks the roots (`markroot`). Fixed strings (`luaC_fix`: `__mode`,
    /// `__gc`, metamethod names, type names and the memory-error message) are
    /// always old and never swept, so they need not be marked here.
    fn mark_roots(&mut self, roots: &Roots<'_>) {
        let start = self.gc.gray.gray.len();
        let tracer = &mut self.gc.gray;
        tracer.mark_value(roots.registry);
        for &thread in roots.threads {
            tracer.mark(thread);
        }
        for &value in roots.extra {
            tracer.mark_value(value);
        }
        if let Some(thread) = roots.running {
            thread.trace(tracer);
        }
        // Earlier entries are gray already (from an earlier `mark_roots`).
        self.shade_from(start);
    }

    /// Queues `r` for the atomic phase and colours it gray
    /// (`linkgclist(o, g->grayagain)`), so a backward barrier on it does
    /// not queue it a second time.
    pub(super) fn link_gray_again(&mut self, r: GcRef) {
        self.set_color(r, Color::Gray);
        self.gc.gray_again.gray.push(r);
    }

    /// Traces gray objects until the worklist is empty
    /// (`propagateall`).
    pub(super) fn propagate_all(&mut self) {
        let mut tracer = core::mem::take(&mut self.gc.gray);
        while let Some(r) = tracer.pop() {
            let start = tracer.gray.len();
            self.blacken(r, &mut tracer);
            self.shade(&mut tracer, start);
        }
        self.gc.gray = tracer;
    }

    /// The atomic phase (`atomic`): finishes marking in one go and runs the
    /// hooks of the weak-table (#41) and finalizer (#42) tracks in the
    /// reference order.
    pub(crate) fn atomic(&mut self, roots: &Roots<'_>) {
        // The gray-again list of the cycle so far; traversals in this phase
        // fill a new one (old threads and touched objects in generational
        // mode), which must not be traversed again here.
        let gray_again = core::mem::take(&mut self.gc.gray_again);
        self.gc.state = GcState::Atomic;
        self.gc.shrink_stack_max = roots.shrink_stack_max;
        // Mark the running thread, the registry and the other roots again
        // (the reference re-marks `L`, `l_registry` and the type
        // metatables), then everything gray, then the gray-again objects
        // (`g->gray = grayagain; propagateall(g)`).
        self.mark_roots(roots);
        self.propagate_all();
        self.gc.gray.gray.extend_from_slice(&gray_again.gray);
        self.propagate_all();
        // Weak and ephemeron tables: propagate through ephemerons, then
        // remove dead values; resurrect objects with finalizers, then clear
        // again.
        self.converge_ephemerons();
        self.clear_by_values(0, 0);
        let orig_weak = self.gc.weak.len();
        let orig_all = self.gc.all_weak.len();
        self.separate_to_be_finalized(false);
        self.mark_being_finalized();
        self.propagate_all();
        self.converge_ephemerons();
        self.clear_by_keys();
        self.clear_by_values(orig_weak, orig_all);
        self.gc.shrink_stack_max = None;
        // Dead short strings stay in the intern table: once freed, their
        // stale handles match nothing, and `new_string` resurrects one that
        // is found before the sweep frees it. The table is purged when it is
        // rebuilt and shrunk at the end of a cycle, never walked here (#86).
        // The objects this cycle did not reach keep the old white and are
        // dead from now on (`atomic` flips the current white).
        self.gc.current_white = self.gc.current_white.other_white();
    }

    /// Frees every white object of every arena and turns the survivors
    /// white (`GCSswpallgc`). Recomputes the byte estimate and the
    /// threshold of the next collection. Returns the number of freed
    /// objects.
    fn sweep_all(&mut self) -> usize {
        let white = self.gc.current_white;
        let mut freed_bytes = 0;
        let mut freed = 0;
        let interned = &mut self.interned;
        freed += self.strings.sweep(
            white,
            |h, o| {
                freed_bytes += object_bytes(&o);
                if o.kind() == crate::value::StringKind::Short {
                    interned.remove(o.hash(), h);
                }
            },
            |_| {},
        );
        freed += self
            .tables
            .sweep(white, |_, o| freed_bytes += object_bytes(&o), |_| {});
        freed += self
            .lua_functions
            .sweep(white, |_, o| freed_bytes += object_bytes(&o), |_| {});
        freed += self
            .rust_functions
            .sweep(white, |_, o| freed_bytes += object_bytes(&o), |_| {});
        freed += self
            .userdata
            .sweep(white, |_, o| freed_bytes += object_bytes(&o), |_| {});
        freed += self
            .threads
            .sweep(white, |_, o| freed_bytes += object_bytes(&o), |_| {});
        freed += self
            .protos
            .sweep(white, |_, o| freed_bytes += object_bytes(&o), |_| {});
        freed += self
            .upvalues
            .sweep(white, |_, o| freed_bytes += object_bytes(&o), |_| {});
        self.gc.sweep = SweepCursor::default();
        self.account_free(freed_bytes);
        freed
    }

    /// The colour of the object `r` names, or `None` for a stale handle.
    pub(super) fn color_of(&self, r: GcRef) -> Option<Color> {
        match r {
            GcRef::String(h) => self.strings.color(h).ok(),
            GcRef::Table(h) => self.tables.color(h).ok(),
            GcRef::LuaFunction(h) => self.lua_functions.color(h).ok(),
            GcRef::RustFunction(h) => self.rust_functions.color(h).ok(),
            GcRef::Userdata(h) => self.userdata.color(h).ok(),
            GcRef::Thread(h) => self.threads.color(h).ok(),
            GcRef::Proto(h) => self.protos.color(h).ok(),
            GcRef::Upvalue(h) => self.upvalues.color(h).ok(),
        }
    }

    pub(super) fn set_color(&mut self, r: GcRef, color: Color) {
        // A stale `r` has no colour to set.
        let _ = match r {
            GcRef::String(h) => self.strings.set_color(h, color),
            GcRef::Table(h) => self.tables.set_color(h, color),
            GcRef::LuaFunction(h) => self.lua_functions.set_color(h, color),
            GcRef::RustFunction(h) => self.rust_functions.set_color(h, color),
            GcRef::Userdata(h) => self.userdata.set_color(h, color),
            GcRef::Thread(h) => self.threads.set_color(h, color),
            GcRef::Proto(h) => self.protos.set_color(h, color),
            GcRef::Upvalue(h) => self.upvalues.set_color(h, color),
        };
    }

    /// The generational age of the object `r` names, or `None` for a stale
    /// handle (`getage`).
    pub(super) fn age_of(&self, r: GcRef) -> Option<Age> {
        match r {
            GcRef::String(h) => self.strings.age(h).ok(),
            GcRef::Table(h) => self.tables.age(h).ok(),
            GcRef::LuaFunction(h) => self.lua_functions.age(h).ok(),
            GcRef::RustFunction(h) => self.rust_functions.age(h).ok(),
            GcRef::Userdata(h) => self.userdata.age(h).ok(),
            GcRef::Thread(h) => self.threads.age(h).ok(),
            GcRef::Proto(h) => self.protos.age(h).ok(),
            GcRef::Upvalue(h) => self.upvalues.age(h).ok(),
        }
    }

    /// Sets the generational age of the object `r` names (`setage`).
    pub(super) fn set_age(&mut self, r: GcRef, age: Age) {
        // A stale `r` has no age to set.
        let _ = match r {
            GcRef::String(h) => self.strings.set_age(h, age),
            GcRef::Table(h) => self.tables.set_age(h, age),
            GcRef::LuaFunction(h) => self.lua_functions.set_age(h, age),
            GcRef::RustFunction(h) => self.rust_functions.set_age(h, age),
            GcRef::Userdata(h) => self.userdata.set_age(h, age),
            GcRef::Thread(h) => self.threads.set_age(h, age),
            GcRef::Proto(h) => self.protos.set_age(h, age),
            GcRef::Upvalue(h) => self.upvalues.set_age(h, age),
        };
    }

    /// Whether the object `r` names is old (`isold`).
    pub(super) fn is_old(&self, r: GcRef) -> bool {
        self.age_of(r).is_some_and(Age::is_old)
    }

    /// Checks whether the black object `r`, just traversed, must stay on a
    /// gray list for the generational collector (`genlink`): a `Touched1`
    /// object goes back onto the gray-again list, a `Touched2` one becomes
    /// `Old`. Nothing happens in incremental mode, where every object is
    /// `New`.
    pub(super) fn gen_link(&mut self, r: GcRef) {
        match self.age_of(r) {
            Some(Age::Touched1) => self.link_gray_again(r),
            Some(Age::Touched2) => self.set_age(r, Age::Old),
            _ => {}
        }
    }

    /// Marks the object `r` names (`markobject`): a white object turns gray
    /// and goes onto the worklist; anything else is left alone. The hooks
    /// mark through this (or [`mark_value`](Self::mark_value)), so every
    /// entry of the worklist is gray.
    pub(super) fn mark_object(&mut self, r: GcRef) {
        if self.shade_one(r) {
            self.gc.gray.gray.push(r);
        }
    }

    /// Colours the white object `r` gray and counts its bytes in `GCmarked`
    /// (`reallymarkobject`). Returns whether it was white.
    fn shade_one(&mut self, r: GcRef) -> bool {
        if !self.color_of(r).is_some_and(Color::is_white) {
            return false;
        }
        self.gc.marked += self.object_bytes_of(r);
        self.set_color(r, Color::Gray);
        true
    }

    /// The estimated size of the object `r` names (`objsize`), or 0 for a
    /// stale handle.
    fn object_bytes_of(&self, r: GcRef) -> usize {
        match r {
            GcRef::String(h) => LuaString::bytes_of(self, h),
            GcRef::Table(h) => Table::bytes_of(self, h),
            GcRef::LuaFunction(h) => crate::value::LuaFunction::bytes_of(self, h),
            GcRef::RustFunction(h) => crate::value::RustFunction::bytes_of(self, h),
            GcRef::Userdata(h) => crate::value::Userdata::bytes_of(self, h),
            GcRef::Thread(h) => Thread::bytes_of(self, h),
            GcRef::Proto(h) => LuaProto::bytes_of(self, h),
            GcRef::Upvalue(h) => crate::value::Upvalue::bytes_of(self, h),
        }
    }

    /// Marks the object `value` refers to, if any (`markvalue`).
    // Unused since the hooks of #41 and #42 mark objects directly.
    #[allow(dead_code)]
    pub(super) fn mark_value(&mut self, value: Value) {
        if let Some(r) = value.gc_ref() {
            self.mark_object(r);
        }
    }

    /// [`shade`](Self::shade) on the heap's own worklist.
    fn shade_from(&mut self, start: usize) {
        let mut tracer = core::mem::take(&mut self.gc.gray);
        self.shade(&mut tracer, start);
        self.gc.gray = tracer;
    }

    /// Colours the worklist entries from `start` on gray if they are white,
    /// and drops the others (already reached, or stale).
    fn shade(&mut self, tracer: &mut Tracer, start: usize) {
        let mut kept = start;
        for i in start..tracer.gray.len() {
            let r = tracer.gray[i];
            if self.shade_one(r) {
                tracer.gray[kept] = r;
                kept += 1;
            }
        }
        tracer.gray.truncate(kept);
    }

    /// Colours a gray object black and traces its references
    /// (`propagatemark`).
    fn blacken(&mut self, r: GcRef, tracer: &mut Tracer) {
        self.set_color(r, Color::Black);
        match r {
            // Strings refer to nothing.
            GcRef::String(_) => {}
            GcRef::Table(h) => self.trace_table(h, tracer),
            GcRef::LuaFunction(h) => self.trace_object(h, tracer),
            GcRef::RustFunction(h) => self.trace_object(h, tracer),
            GcRef::Userdata(h) => {
                self.trace_object(h, tracer);
                self.gen_link(r);
            }
            GcRef::Thread(h) => {
                // A thread's stack can change between steps (an open
                // upvalue of a suspended coroutine is assigned through
                // `Heap::get_mut`) and has no barrier, so the atomic phase
                // traverses every thread again, as `traversethread` links
                // it into `grayagain` during propagation; an old thread is
                // traversed by every minor collection the same way.
                if self.gc.state == GcState::Propagate || self.age_of(r).is_some_and(Age::is_old) {
                    self.link_gray_again(r);
                }
                // In the atomic phase, which traverses every thread, shrink
                // non-running stacks outside emergency collections and clear
                // the dead part before marking the live part (`traversethread`,
                // #84, #154). Before, `Thread::trace` marks only the live part.
                if self.gc.state == GcState::Atomic {
                    let mut bytes_delta: Option<(usize, usize)> = None;
                    if let Ok(thread) = self.threads.get_mut(h) {
                        if let Some(max_stack) = self.gc.shrink_stack_max {
                            // A thread that ran since the previous atomic
                            // phase keeps its stack this once (see
                            // `ran_since_gc`).
                            let ran = core::mem::take(&mut thread.ran_since_gc);
                            if !ran && thread.stack.len() >= crate::vm::stack::EXTRA_STACK {
                                let before = HeapObject::extra_bytes(thread);
                                thread.shrink_stack(max_stack);
                                let after = HeapObject::extra_bytes(thread);
                                if before != after {
                                    bytes_delta = Some((before, after));
                                }
                            }
                        }
                        thread.clear_dead();
                    }
                    if let Some((before, after)) = bytes_delta {
                        self.account_growth(before, after);
                        if after < before {
                            self.gc.marked = self.gc.marked.saturating_sub(before - after);
                        }
                    }
                }
                self.trace_object(h, tracer);
            }
            GcRef::Proto(h) => self.trace_object(h, tracer),
            GcRef::Upvalue(h) => self.trace_object(h, tracer),
        }
    }

    pub(super) fn trace_object<T: HeapObject>(&self, h: Gc<T>, tracer: &mut Tracer) {
        if let Ok(obj) = self.get(h) {
            obj.trace(tracer);
        }
    }
}
