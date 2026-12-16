//! Stepping and write barriers (`singlestep`, `incstep`, `luaC_step`,
//! `luaC_barrier_` and `luaC_barrierback_` of `lgc.c`).
//!
//! A collection is split into bounded steps that the VM runs at its safe
//! points: one gray object per propagate step, [`SWEEP_MAX`] slots per sweep
//! step, and one whole atomic phase. The debt decides when a step is due
//! (`luaC_condGC`) and how much work one `luaC_step` does.
//!
//! # Contract
//!
//! - The VM's safe points call [`Heap::step`] when
//!   [`Heap::should_collect`] says a collection is due (`luaC_condGC` →
//!   `luaC_step`); `step` runs [`single_step`](Heap::single_step) until
//!   its budget is used.
//! - Every store of a value into a heap object goes through a `Heap`
//!   method that calls a barrier after the store:
//!   - tables: [`Heap::table_set`], [`Heap::table_set_int`] →
//!     [`barrier_back`](Heap::barrier_back) (`luaC_barrierback`), for the
//!     key and the value;
//!   - userdata user values ([`Heap::set_user_value`]) →
//!     [`barrier_back_ref`](Heap::barrier_back_ref), as
//!     `lua_setiuservalue`;
//!   - metatables ([`Heap::set_metatable`]) and closed upvalues
//!     ([`Heap::upvalue_set`], [`Heap::close_upvalue`]) →
//!     [`barrier`](Heap::barrier) (`luaC_barrier`).
//!
//!   `Heap::get_mut` only gives out object kinds that need no barrier
//!   ([`NoBarrier`](crate::heap::NoBarrier): threads, which the atomic
//!   phase traverses again), so a store elsewhere cannot skip one.

use core::mem::size_of;

use super::{GcKind, GcState, SweepCursor, param};
use crate::heap::{Age, Arena, Color, Gc, GcRef, Heap, HeapObject, Roots, SweepStep};
use crate::table::Table;
use crate::value::Value;

/// The maximum number of slots one sweep step visits (`GCSWEEPMAX`).
const SWEEP_MAX: usize = 20;

/// The number of arenas the sweep walks, in [`Heap::arena_len`] order.
const SWEEP_ARENAS: usize = 8;

/// What one [`Heap::single_step`] did (`singlestep`'s result).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StepResult {
    /// The step did this many units of work (`propagatemark`'s traversed
    /// slots, or `GCSWEEPMAX`).
    Work(usize),
    /// The atomic phase ran (`atomicstep`).
    Atomic,
    /// The atomic phase of a major collection returned to minor
    /// collections (`step2minor`).
    ToMinor,
    /// The cycle finished; the collector is in pause (`step2pause`).
    Finished,
    /// The collector is in `CallFin` and an object waits for its
    /// finalizer, which only the VM can call.
    CallFin,
}

impl Heap {
    /// A collection step at a safe point (`luaC_step`): a minor collection
    /// in generational mode, an incremental step otherwise. Returns the
    /// number of freed objects.
    pub(crate) fn step(&mut self, roots: &Roots<'_>) -> usize {
        match self.gc.kind {
            GcKind::Incremental | GcKind::GenMajor => self.inc_step(roots),
            GcKind::GenMinor => {
                let freed = self.young_collection(roots);
                self.set_minor_debt();
                freed
            }
        }
    }

    /// An incremental step (`incstep`): runs single steps until the work
    /// of `stepmul` is done, then sets the debt for the next one. Returns
    /// the number of freed objects.
    fn inc_step(&mut self, roots: &Roots<'_>) -> usize {
        let stepsize = super::applyparam(self.gc.params[param::STEPSIZE], 100);
        let work2do = super::applyparam(
            self.gc.params[param::STEPMUL],
            stepsize / size_of::<*const ()>() as i64,
        );
        // A zero work budget means a full collection, as in `incstep`.
        let fast = work2do == 0;
        let mut work = work2do;
        let mut freed = 0;
        loop {
            let (result, freed_now) = self.single_step(roots, fast);
            freed += freed_now;
            match result {
                // Back in minor mode, with the debt set.
                StepResult::ToMinor => return freed,
                StepResult::Finished | StepResult::CallFin => break,
                // The atomic phase ends a step unless the collection is
                // running as fast as possible.
                StepResult::Atomic if !fast => break,
                StepResult::Work(units) if !fast => {
                    work -= units as i64;
                    if work <= 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
        if self.gc.state == GcState::Pause {
            self.set_pause();
        } else {
            self.set_debt(stepsize);
        }
        freed
    }

    /// Exactly one bounded step, whatever the debt says: one single step
    /// of an incremental cycle, or a whole minor collection. Used by the
    /// `gc_step_stress` test mode to exercise every safe point.
    #[cfg(test)]
    pub(crate) fn step_once(&mut self, roots: &Roots<'_>) -> usize {
        if self.gc.kind == GcKind::GenMinor {
            let freed = self.young_collection(roots);
            self.set_minor_debt();
            freed
        } else {
            self.single_step(roots, false).1
        }
    }

    /// Finishes a cycle that a previous step left unfinished, so a full
    /// collection starts from pause (`fullinc`). A cycle that is still
    /// marking is abandoned: no white has flipped yet, so nothing is dead,
    /// and the sweep only turns the gray and black objects white again.
    /// Running its atomic phase instead would mark the whole heap once more
    /// for nothing.
    ///
    /// Objects still waiting for their finalizer stay queued: the VM
    /// calls them before a full collection (`fullinc` runs the old cycle
    /// to pause, `GCTM` included), and they are roots of the new cycle in
    /// any case. Emergency collections (`g->gcemergency`) also use this to
    /// advance to `GcState::Pause` without running finalizers.
    pub(crate) fn finish_cycle(&mut self, roots: &Roots<'_>) {
        if self.keep_invariant() {
            self.enter_sweep();
        }
        while self.gc.state != GcState::Pause {
            if self.gc.state == GcState::CallFin {
                self.gc.state = GcState::Pause;
                break;
            }
            let _ = self.single_step(roots, true);
        }
    }

    /// One unit of work in the current [`GcState`] (`singlestep`). When
    /// `fast` is true it finishes the phase instead of doing a bounded
    /// amount of it.
    pub(super) fn single_step(&mut self, roots: &Roots<'_>, fast: bool) -> (StepResult, usize) {
        let (result, freed) = match self.gc.state {
            GcState::Pause => {
                self.restart_collection(roots);
                self.gc.state = GcState::Propagate;
                (StepResult::Work(1), 0)
            }
            GcState::Propagate => {
                if fast || self.gc.gray.is_empty() {
                    self.gc.state = GcState::EnterAtomic;
                    (StepResult::Work(1), 0)
                } else {
                    (StepResult::Work(self.propagate_mark()), 0)
                }
            }
            GcState::EnterAtomic => {
                self.atomic(roots);
                match self.check_major_minor() {
                    (true, freed) => (StepResult::ToMinor, freed),
                    (false, _) => {
                        self.enter_sweep();
                        (StepResult::Atomic, 0)
                    }
                }
            }
            // `atomic` runs inside one step, so this state is never seen
            // between steps.
            GcState::Atomic => {
                self.enter_sweep();
                (StepResult::Atomic, 0)
            }
            GcState::SwpAllGc => {
                let (freed, done) = self.sweep_some(SWEEP_MAX);
                if done {
                    self.gc.state = GcState::SwpFinObj;
                }
                (StepResult::Work(SWEEP_MAX), freed)
            }
            // The objects with finalizers and the ones waiting for them
            // share the arenas of the ordinary objects, so `SwpAllGc`
            // freed them already; these phases only drop stale handles
            // from the two lists.
            GcState::SwpFinObj => {
                self.sweep_fin_objects();
                self.gc.state = GcState::SwpToBeFnz;
                (StepResult::Work(SWEEP_MAX), 0)
            }
            GcState::SwpToBeFnz => {
                self.sweep_to_be_finalized();
                self.gc.state = GcState::SwpEnd;
                (StepResult::Work(SWEEP_MAX), 0)
            }
            GcState::SwpEnd => {
                // `checkSizes`.
                self.interned.shrink_if_sparse(&self.strings);
                self.gc.state = GcState::CallFin;
                (StepResult::Work(SWEEP_MAX), 0)
            }
            // The heap cannot call Lua: while objects wait for their
            // finalizer the step ends here, and the VM calls one (`GCTM`)
            // after the step. The cycle finishes once none is left.
            GcState::CallFin if self.has_pending_finalizers() => (StepResult::CallFin, 0),
            GcState::CallFin => {
                self.gc.state = GcState::Pause;
                (StepResult::Finished, 0)
            }
        };
        (result, freed)
    }

    /// Traces one gray object (`propagatemark`) and returns the work it
    /// took, in slots.
    ///
    /// The reference's `traverse*` functions return the number of slots
    /// they visited (`1 + nupvalues`, `1 + asize + 2 * sizenode`, the live
    /// stack, ...), and `work2do` is in those units. Counting bytes instead
    /// would spend a step's budget about `size_of::<Value>()` times too
    /// fast, and marking would fall behind allocation. The object's size in
    /// value-sized slots is the same measure for this heap.
    fn propagate_mark(&mut self) -> usize {
        let Some(r) = self.gc.gray.pop() else {
            return 0;
        };
        let work = (self.object_bytes_of(r) / size_of::<Value>()).max(1);
        let mut tracer = core::mem::take(&mut self.gc.gray);
        let start = tracer.gray.len();
        self.blacken(r, &mut tracer);
        self.shade(&mut tracer, start);
        self.gc.gray = tracer;
        work
    }

    /// Starts sweeping the arenas (`entersweep`).
    pub(super) fn enter_sweep(&mut self) {
        self.gc.state = GcState::SwpAllGc;
        self.gc.sweep = SweepCursor {
            arena: 0,
            next: 0,
            limit: self.arena_len(0),
        };
    }

    /// Sweeps at most `max` slots, continuing where the last step stopped
    /// (`sweepstep`). Returns the number of freed objects and whether every
    /// arena is done.
    fn sweep_some(&mut self, max: usize) -> (usize, bool) {
        let white = self.gc.current_white;
        let mut cursor = self.gc.sweep;
        let mut freed = 0;
        let mut freed_bytes = 0;
        let mut budget = max;
        while budget > 0 {
            if cursor.next >= cursor.limit {
                cursor.arena += 1;
                cursor.next = 0;
                if cursor.arena >= SWEEP_ARENAS {
                    self.gc.sweep = cursor;
                    self.account_free(freed_bytes);
                    return (freed, true);
                }
                cursor.limit = self.arena_len(cursor.arena);
                continue;
            }
            let n = budget.min(cursor.limit - cursor.next);
            let step = match cursor.arena {
                0 => {
                    let interned = &mut self.interned;
                    self.strings.sweep_step(
                        cursor.next,
                        n,
                        white,
                        &mut |h, o| {
                            freed_bytes += crate::heap::object_bytes(&o);
                            if o.kind() == crate::value::StringKind::Short {
                                interned.remove(o.hash(), h);
                            }
                        },
                        &mut |_| {},
                    )
                }
                1 => {
                    let pool = &mut self.table_pool;
                    self.tables.sweep_step(
                        cursor.next,
                        n,
                        white,
                        &mut |_, mut o| {
                            freed_bytes += crate::heap::object_bytes(&o);
                            pool.recycle(&mut o);
                        },
                        &mut |_| {},
                    )
                }
                2 => sweep_arena(
                    &mut self.lua_functions,
                    cursor.next,
                    n,
                    white,
                    &mut freed_bytes,
                ),
                3 => sweep_arena(
                    &mut self.rust_functions,
                    cursor.next,
                    n,
                    white,
                    &mut freed_bytes,
                ),
                4 => sweep_arena(&mut self.userdata, cursor.next, n, white, &mut freed_bytes),
                5 => {
                    let pool = &mut self.thread_pool;
                    self.threads.sweep_step(
                        cursor.next,
                        n,
                        white,
                        &mut |_, o| {
                            freed_bytes += crate::heap::object_bytes(&o);
                            pool.recycle(o);
                        },
                        &mut |_| {},
                    )
                }
                6 => sweep_arena(&mut self.protos, cursor.next, n, white, &mut freed_bytes),
                7 => sweep_arena(&mut self.upvalues, cursor.next, n, white, &mut freed_bytes),
                _ => unreachable!("there are {SWEEP_ARENAS} arenas"),
            };
            freed += step.freed;
            cursor.next = step.next;
            budget -= n;
        }
        self.gc.sweep = cursor;
        self.account_free(freed_bytes);
        (freed, false)
    }

    /// Whether the collector must keep the tri-colour invariant now
    /// (`keepinvariant`): marking is in progress, so a black object must
    /// not point to a white one. During the sweep and in pause it may.
    fn keep_invariant(&self) -> bool {
        matches!(
            self.gc.state,
            GcState::Propagate | GcState::EnterAtomic | GcState::Atomic
        )
    }

    /// Whether `r` names an object in the current white, that is, one the
    /// running cycle has not marked and that is not dead yet (`iswhite`
    /// without `isdead`).
    fn is_current_white(&self, r: GcRef) -> bool {
        self.color_of(r) == Some(self.gc.current_white)
    }

    /// The forward barrier (`luaC_barrier`): `value` has just been stored
    /// into the object `parent`. If `parent` is black and `value` white
    /// while the invariant holds (marking, or between minor collections),
    /// `value` is marked, and becomes `Old0` if `parent` is old (it may
    /// still point to young objects, so it cannot be plain old yet). In the
    /// sweep phase of an incremental cycle `parent` turns white instead, so
    /// no further barrier fires for it.
    #[inline]
    pub(crate) fn barrier(&mut self, parent: GcRef, value: Value) {
        if let Some(value) = value.gc_ref() {
            self.object_barrier(parent, value);
        }
    }

    /// The forward barrier for an object that is not a value
    /// (`luaC_objbarrier`): `child`, such as an upvalue, has just been
    /// stored into `parent`. Same rules as [`Heap::barrier`].
    #[inline]
    pub(crate) fn object_barrier(&mut self, parent: GcRef, child: GcRef) {
        if !self.color_of(parent).is_some_and(Color::is_black) || !self.is_current_white(child) {
            return;
        }
        if self.keep_invariant() {
            self.mark_object(child);
            if self.is_old(parent) {
                self.set_age(child, Age::Old0);
            }
        } else if self.gc.kind != GcKind::GenMinor {
            // `makewhite(g, o)`: sweep `parent` now.
            self.set_color(parent, self.gc.current_white);
        }
    }

    /// The backward barrier for tables (`luaC_barrierback`): `value` (a key
    /// or a value) has just been stored into table `t`.
    #[inline(always)]
    pub(crate) fn barrier_back(&mut self, t: Gc<Table>, value: Value) {
        if let Some(child) = value.gc_ref() {
            if self.tables.color(t) == Ok(Color::Black) {
                self.barrier_back_slow(GcRef::Table(t), child);
            }
        }
    }

    /// The backward barrier (`luaC_barrierback`): `value` has just been
    /// stored into `parent` (a table, or a userdata's user value). If
    /// `parent` is black and `value` white, `parent` turns gray again and
    /// goes onto the gray-again list, so the atomic phase traverses it
    /// again. An old `parent` becomes `Touched1`; a `Touched2` one is still
    /// on the list and only turns gray.
    #[inline(always)]
    pub(crate) fn barrier_back_ref(&mut self, parent: GcRef, value: Value) {
        if let Some(child) = value.gc_ref() {
            if self.color_of(parent) == Some(Color::Black) {
                self.barrier_back_slow(parent, child);
            }
        }
    }

    #[cold]
    fn barrier_back_slow(&mut self, parent: GcRef, value: GcRef) {
        if !self.is_current_white(value) {
            return;
        }
        if self.age_of(parent) == Some(Age::Touched2) {
            self.set_color(parent, Color::Gray);
        } else {
            self.link_gray_again(parent);
        }
        if self.is_old(parent) {
            self.set_age(parent, Age::Touched1);
        }
    }
}

/// One bounded sweep step of an arena (`sweeplist`), counting the bytes it
/// frees in `freed_bytes`.
fn sweep_arena<T: HeapObject>(
    arena: &mut Arena<T>,
    start: usize,
    max: usize,
    white: Color,
    freed_bytes: &mut usize,
) -> SweepStep {
    arena.sweep_step(
        start,
        max,
        white,
        &mut |_, o| *freed_bytes += crate::heap::object_bytes(&o),
        &mut |_| {},
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roots() -> Roots<'static> {
        Roots {
            registry: Value::Nil,
            threads: &[],
            extra: &[],
            running: None,
            shrink_stack_max: None,
        }
    }

    #[test]
    fn a_zero_work_budget_runs_the_phase_to_its_end() {
        let mut heap = Heap::default();
        let garbage = heap.alloc(Table::new());
        // `stepmul` 0 makes the work budget zero, which `incstep` treats as
        // "finish the cycle": `single_step` is called with `fast` set.
        heap.gc.params[param::STEPMUL] = 0;
        let _ = heap.step(&roots());
        assert!(!heap.contains(garbage));
    }

    #[test]
    fn an_atomic_state_between_steps_enters_the_sweep() {
        let mut heap = Heap::default();
        heap.gc.state = GcState::Atomic;
        let (result, freed) = heap.single_step(&roots(), false);
        assert_eq!(result, StepResult::Atomic);
        assert_eq!(freed, 0);
        assert_eq!(heap.gc.state, GcState::SwpAllGc);
    }

    #[test]
    fn propagate_mark_on_an_empty_worklist_does_nothing() {
        let mut heap = Heap::default();
        assert_eq!(heap.propagate_mark(), 0);
    }

    #[test]
    fn a_backward_barrier_ignores_non_heap_values() {
        let mut heap = Heap::default();
        let table = heap.alloc(Table::new());
        heap.barrier_back_ref(GcRef::Table(table), Value::Integer(1));
    }
}
